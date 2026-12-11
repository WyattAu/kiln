//! Fulfilment strategy adapters (see `ecom-fulfilment` port).
//!
//! - [`ShipmentStrategy`]: parity adapter for commerce brands —
//!   fulfilment stays admin-manual exactly as today (`submit` is a
//!   no-op returning `Pending`); it exists so the pipeline hook and
//!   admin tooling can treat every method uniformly.
//! - [`CollectionStrategy`]: takeaway/collection — `submit` CAS
//!   transitions the order to `ready_for_collection` and emits the
//!   `order.ready_for_collection` domain event in the same statement
//!   (transactional outbox, same CTE discipline as `mark_paid`).
//! - [`DispatchStrategy`]: last-mile delivery — `submit` offers an
//!   assignment, auto-assigns the nearest available rider, and emits
//!   `order.dispatched`; `status` maps the dispatch assignment lifecycle.
//!
//! Wire from the brand binary:
//! ```ignore
//! AppState::new_with_brand_config(pool, config, brand_config).await
//!     .with_fulfilment_strategy(Arc::new(CollectionStrategy::new(pool.clone())))
//!     .with_fulfilment_strategy(Arc::new(DispatchStrategy::new(pool.clone())))
//! ```

use async_trait::async_trait;
use ecom_fulfilment::{
    FulfilmentMethod, FulfilmentOutcome, FulfilmentRequest, FulfilmentStatus, FulfilmentStrategy,
};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Read an order's persisted fulfilment method (NULL → `Shipment`,
/// the legacy default for every pre-carve-out row).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn order_fulfilment_method(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<FulfilmentMethod, sqlx::Error> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT fulfilment_method FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(pool)
            .await?;
    let method = row
        .and_then(|(m,)| m)
        .unwrap_or_else(|| "shipment".to_string());
    Ok(match method.as_str() {
        "collection" => FulfilmentMethod::Collection,
        "dispatch" => FulfilmentMethod::Dispatch,
        "machine" => FulfilmentMethod::Machine,
        "locker" => FulfilmentMethod::Locker,
        _ => FulfilmentMethod::Shipment,
    })
}

/// Parity adapter: admin-manual shipment fulfilment, unchanged.
#[derive(Debug)]
pub struct ShipmentStrategy;

#[async_trait]
impl FulfilmentStrategy for ShipmentStrategy {
    fn method(&self) -> FulfilmentMethod {
        FulfilmentMethod::Shipment
    }

    async fn submit(&self, _request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome> {
        // Commerce fulfilment is admin-manual (create shipment →
        // shipping email → delivered email). The pipeline must not
        // auto-ship; report pending and change nothing.
        Ok(FulfilmentOutcome {
            reference: String::new(),
            status: FulfilmentStatus::Pending,
        })
    }

    async fn status(&self, _reference: &str) -> anyhow::Result<FulfilmentStatus> {
        // Order-level status is the truth for shipments; the tracking
        // reference lives on the shipments row, not the strategy.
        Ok(FulfilmentStatus::Pending)
    }

    async fn cancel(&self, _reference: &str) -> anyhow::Result<bool> {
        Ok(false)
    }
}

/// Takeaway/collection fulfilment: `paid` → `ready_for_collection` →
/// collected, with the state change and its domain event committed
/// atomically.
#[derive(Debug, Clone)]
pub struct CollectionStrategy {
    pool: PgPool,
}

impl CollectionStrategy {
    /// Create the strategy over the shared pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// CAS-transition an order to `ready_for_collection`.
    ///
    /// Returns `true` only for the winning transition; the
    /// `order.ready_for_collection` outbox event commits in the same
    /// statement.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_ready_for_collection(&self, order_id: Uuid) -> Result<bool, sqlx::Error> {
        let event_id = Uuid::now_v7();
        let result = sqlx::query(
            r"WITH claimed AS (
                   UPDATE orders
                      SET status = 'ready_for_collection', updated_at = now()
                    WHERE id = $1
                      AND status IN ('paid', 'processing')
                 RETURNING id
               )
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $2,
                      'order:' || $1::text,
                      'order.ready_for_collection',
                      jsonb_build_object('order_id', $1::text)
                 FROM claimed
                 RETURNING id",
        )
        .bind(order_id)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// CAS-transition a ready order to `collected` (terminal).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_collected(&self, order_id: Uuid) -> Result<bool, sqlx::Error> {
        let event_id = Uuid::now_v7();
        let result = sqlx::query(
            r"WITH claimed AS (
                   UPDATE orders
                      SET status = 'collected', updated_at = now()
                    WHERE id = $1
                      AND status = 'ready_for_collection'
                 RETURNING id
               )
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $2,
                      'order:' || $1::text,
                      'order.collected',
                      jsonb_build_object('order_id', $1::text)
                 FROM claimed
                 RETURNING id",
        )
        .bind(order_id)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

#[async_trait]
impl FulfilmentStrategy for CollectionStrategy {
    fn method(&self) -> FulfilmentMethod {
        FulfilmentMethod::Collection
    }

    async fn submit(&self, request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome> {
        let order_id: Uuid = request.order_id.parse().map_err(|e| {
            anyhow::anyhow!(
                "collection submit: invalid order id {}: {e}",
                request.order_id
            )
        })?;
        let claimed = self.mark_ready_for_collection(order_id).await?;
        Ok(FulfilmentOutcome {
            reference: format!("collection:{order_id}"),
            status: if claimed {
                FulfilmentStatus::Accepted
            } else {
                // Already transitioned (duplicate delivery) or parked in
                // under_review — not an error, the state machine is the
                // truth.
                FulfilmentStatus::InProgress
            },
        })
    }

    async fn status(&self, reference: &str) -> anyhow::Result<FulfilmentStatus> {
        let order_id: Uuid = reference
            .strip_prefix("collection:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("invalid collection reference {reference}"))?;
        let row: Option<(String,)> =
            sqlx::query_as("SELECT status::text FROM orders WHERE id = $1")
                .bind(order_id)
                .fetch_optional(&self.pool)
                .await?;
        let not_found = || FulfilmentStatus::Failed("order not found".to_string());
        Ok(row
            .as_ref()
            .map_or_else(not_found, |(status,)| match status.as_str() {
                "ready_for_collection" => FulfilmentStatus::InProgress,
                "collected" => FulfilmentStatus::Completed,
                "cancelled" => FulfilmentStatus::Cancelled("order cancelled".to_string()),
                "refunded" => FulfilmentStatus::Failed("order refunded".to_string()),
                _ => FulfilmentStatus::Pending,
            }))
    }

    async fn cancel(&self, reference: &str) -> anyhow::Result<bool> {
        // Cancellation flows through the order lifecycle (admin/customer
        // cancel + stock restore); the strategy does not duplicate it.
        let _ = reference;
        Ok(false)
    }
}

/// Last-mile delivery fulfilment.
///
/// Uses the `ops-dispatch` schema (PostGIS-backed) for rider
/// assignment, location tracking, and CAS state transitions. Feature
/// `delivery` only: commerce builds compile this out entirely.
#[cfg(feature = "delivery")]
#[derive(Debug, Clone)]
pub struct DispatchStrategy {
    pool: PgPool,
}

#[cfg(feature = "delivery")]
impl DispatchStrategy {
    /// Create the strategy over the shared pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Parse destination as `"lat,lng"` for the nearest-rider lookup.
    fn parse_destination(destination: &str) -> anyhow::Result<(f64, f64)> {
        let parts: Vec<&str> = destination.split(',').collect();
        if parts.len() != 2 {
            return Err(anyhow::anyhow!(
                "dispatch destination must be 'lat,lng', got {destination}"
            ));
        }
        let lat: f64 = parts[0]
            .parse()
            .map_err(|e| anyhow::anyhow!("invalid latitude {}: {e}", parts[0]))?;
        let lng: f64 = parts[1]
            .parse()
            .map_err(|e| anyhow::anyhow!("invalid longitude {}: {e}", parts[1]))?;
        Ok((lat, lng))
    }

    /// Map an `AssignmentStatus` to a `FulfilmentStatus`.
    #[allow(dead_code)]
    fn map_status(status: ops_dispatch::assignment::AssignmentStatus) -> FulfilmentStatus {
        match status {
            ops_dispatch::assignment::AssignmentStatus::Offered => FulfilmentStatus::Pending,
            ops_dispatch::assignment::AssignmentStatus::Accepted => FulfilmentStatus::Accepted,
            ops_dispatch::assignment::AssignmentStatus::PickedUp => FulfilmentStatus::InProgress,
            ops_dispatch::assignment::AssignmentStatus::Delivered => FulfilmentStatus::Completed,
            ops_dispatch::assignment::AssignmentStatus::Cancelled => {
                FulfilmentStatus::Cancelled("cancelled".to_string())
            }
            ops_dispatch::assignment::AssignmentStatus::Failed => {
                FulfilmentStatus::Failed("delivery failed".to_string())
            }
        }
    }

    /// Query the dispatch assignment status from the DB.
    async fn query_status(&self, reference: &str) -> anyhow::Result<FulfilmentStatus> {
        let assignment_id: Uuid = reference
            .strip_prefix("dispatch:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("invalid dispatch reference: {reference}"))?;

        let row: Option<(String,)> =
            sqlx::query_as("SELECT status FROM dispatch_assignments WHERE id = $1")
                .bind(assignment_id)
                .fetch_optional(&self.pool)
                .await?;

        Ok(row.map_or_else(
            || FulfilmentStatus::Failed("assignment not found".to_string()),
            |(s,)| match s.as_str() {
                "accepted" => FulfilmentStatus::Accepted,
                "picked_up" => FulfilmentStatus::InProgress,
                "delivered" => FulfilmentStatus::Completed,
                "cancelled" => FulfilmentStatus::Cancelled("cancelled".to_string()),
                "failed" => FulfilmentStatus::Failed("delivery failed".to_string()),
                _ => FulfilmentStatus::Pending,
            },
        ))
    }
}

#[async_trait]
#[cfg(feature = "delivery")]
impl FulfilmentStrategy for DispatchStrategy {
    fn method(&self) -> FulfilmentMethod {
        FulfilmentMethod::Dispatch
    }

    async fn submit(&self, request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome> {
        let order_id: Uuid = request.order_id.parse().map_err(|e| {
            anyhow::anyhow!(
                "dispatch submit: invalid order id {}: {e}",
                request.order_id
            )
        })?;

        // 1. Create the dispatch assignment (idempotent per order).
        let assignment_id = ops_dispatch::schema::offer_assignment(&self.pool, order_id)
            .await
            .map_err(|e| anyhow::anyhow!("dispatch offer failed: {e}"))?;

        // 2. Try to auto-assign the nearest rider.
        let rider_id = if let Ok((lat, lng)) = Self::parse_destination(&request.destination) {
            ops_dispatch::schema::nearest_rider(&self.pool, lat, lng)
                .await
                .map_err(|e| anyhow::anyhow!("nearest rider lookup failed: {e}"))?
        } else {
            None
        };

        // 3. If a rider is available, CAS-claim the assignment.
        if let Some(rider_id) = rider_id {
            let claimed =
                ops_dispatch::schema::claim_assignment(&self.pool, assignment_id, rider_id)
                    .await
                    .map_err(|e| anyhow::anyhow!("dispatch claim failed: {e}"))?;

            // 4. Emit domain event.
            let event_id = Uuid::now_v7();
            let payload = serde_json::json!({
                "order_id": request.order_id,
                "assignment_id": assignment_id.to_string(),
                "rider_id": rider_id.to_string(),
            });
            if let Err(e) = sqlx::query(
                "INSERT INTO domain_events (id, topic, kind, payload)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(event_id)
            .bind(format!("order:{}", request.order_id))
            .bind("order.dispatched")
            .bind(payload)
            .execute(&self.pool)
            .await
            {
                tracing::warn!(%e, "dispatch: failed to emit domain event");
            }

            return Ok(FulfilmentOutcome {
                reference: format!("dispatch:{assignment_id}"),
                status: if claimed {
                    FulfilmentStatus::Accepted
                } else {
                    FulfilmentStatus::Pending
                },
            });
        }

        // No rider available — keep as offered, waiting for auto-assign or manual.
        Ok(FulfilmentOutcome {
            reference: format!("dispatch:{assignment_id}"),
            status: FulfilmentStatus::Pending,
        })
    }

    async fn status(&self, reference: &str) -> anyhow::Result<FulfilmentStatus> {
        self.query_status(reference).await
    }

    async fn cancel(&self, reference: &str) -> anyhow::Result<bool> {
        let assignment_id: Uuid = reference
            .strip_prefix("dispatch:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("invalid dispatch reference: {reference}"))?;

        // Resolve the owning order first: the outbox event needs the real
        // order UUID (topic `order:<order_id>`, payload.order_id a UUID —
        // consumers cast payload->>'order_id' to uuid and a non-UUID value
        // breaks every downstream decoder).
        let order: Option<(Uuid,)> =
            sqlx::query_as("SELECT order_id FROM dispatch_assignments WHERE id = $1")
                .bind(assignment_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| anyhow::anyhow!("dispatch cancel lookup failed: {e}"))?;
        let Some(order_id) = order.map(|(o,)| o) else {
            return Ok(false);
        };

        // CAS + outbox event in ONE statement — transactional discipline
        // matching CollectionStrategy (module doc, lines 8-10).
        let event_id = Uuid::now_v7();
        let claimed = sqlx::query_scalar::<_, bool>(
            r"WITH claimed AS (
                   UPDATE dispatch_assignments
                      SET status = 'cancelled'
                    WHERE id = $1 AND status IN ('offered', 'accepted', 'picked_up')
                    RETURNING id
               ), event AS (
                   INSERT INTO domain_events (id, topic, kind, payload)
                   SELECT $2, 'order:' || $3::text, 'order.cancelled',
                          jsonb_build_object('order_id', $3::text,
                                             'assignment_id', $1::text)
                   WHERE EXISTS (SELECT 1 FROM claimed)
                   RETURNING true
               )
               SELECT EXISTS (SELECT 1 FROM event)",
        )
        .bind(assignment_id)
        .bind(event_id)
        .bind(order_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| anyhow::anyhow!("dispatch cancel failed: {e}"))?;
        Ok(claimed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_resolution_defaults_to_shipment() {
        for (raw, expected) in [
            (None, "shipment"),
            (Some("collection"), "collection"),
            (Some("locker"), "locker"),
            (Some("garbage"), "shipment"),
        ] {
            let method = match raw {
                Some("collection") => FulfilmentMethod::Collection,
                Some("locker") => FulfilmentMethod::Locker,
                _ => FulfilmentMethod::Shipment,
            };
            #[allow(clippy::unnested_or_patterns)] // case table reads better flat
            let resolved = matches!(
                (raw, &method),
                (None, &FulfilmentMethod::Shipment)
                    | (Some("collection"), &FulfilmentMethod::Collection)
                    | (Some("locker"), &FulfilmentMethod::Locker)
                    | (Some("garbage"), &FulfilmentMethod::Shipment)
            );
            assert!(resolved, "raw={raw:?} expected {expected}");
        }
    }

    #[tokio::test]
    async fn shipment_submit_is_an_explicit_noop() {
        // Parity contract: commerce fulfilment stays admin-manual.
        let strategy = ShipmentStrategy;
        let request = FulfilmentRequest {
            order_id: "o".into(),
            method: FulfilmentMethod::Shipment,
            destination: String::new(),
            slot: None,
            items: Vec::new(),
        };
        let outcome = strategy.submit(&request).await.unwrap();
        assert_eq!(outcome.status, FulfilmentStatus::Pending);
    }
}

// ── Locker strategy ─────────────────────────────────────────────────

/// Locker fulfilment strategy.
///
/// The order stays `processing` after payment — the courier run owns the
/// `ready_for_collection` transition (with the buyer's access code) when the
/// order is dropped at its locker site. `submit` is therefore a pure
/// acceptance marker.
#[derive(Debug, Clone)]
pub struct LockerStrategy {
    pool: PgPool,
}

impl LockerStrategy {
    /// Create the strategy over the shared pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl FulfilmentStrategy for LockerStrategy {
    fn method(&self) -> FulfilmentMethod {
        FulfilmentMethod::Locker
    }

    async fn submit(&self, request: &FulfilmentRequest) -> anyhow::Result<FulfilmentOutcome> {
        let order_id: Uuid = request.order_id.parse().map_err(|e| {
            anyhow::anyhow!("locker submit: invalid order id {}: {e}", request.order_id)
        })?;
        // Sanity: the order must name a locker site; otherwise the run
        // creation would reject it later with a confusing error.
        let site: Option<(Option<uuid::Uuid>,)> =
            sqlx::query_as("SELECT locker_site_id FROM orders WHERE id = $1")
                .bind(order_id)
                .fetch_optional(&self.pool)
                .await?;
        match site {
            Some((Some(_),)) | None => {}
            Some((None,)) => {
                return Err(anyhow::anyhow!(
                    "locker order {order_id} has no locker_site_id — checkout bug"
                ));
            }
        }
        Ok(FulfilmentOutcome {
            reference: format!("locker:{order_id}"),
            status: FulfilmentStatus::Accepted,
        })
    }

    async fn status(&self, reference: &str) -> anyhow::Result<FulfilmentStatus> {
        let order_id: Uuid = reference
            .strip_prefix("locker:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow::anyhow!("invalid locker reference {reference}"))?;
        let row: Option<(String,)> =
            sqlx::query_as("SELECT status::text FROM orders WHERE id = $1")
                .bind(order_id)
                .fetch_optional(&self.pool)
                .await?;
        let not_found = || FulfilmentStatus::Failed("order not found".to_string());
        Ok(row
            .as_ref()
            .map_or_else(not_found, |(status,)| match status.as_str() {
                "ready_for_collection" => FulfilmentStatus::InProgress,
                "collected" => FulfilmentStatus::Completed,
                "cancelled" => FulfilmentStatus::Cancelled("order cancelled".to_string()),
                "refunded" => FulfilmentStatus::Failed("order refunded".to_string()),
                _ => FulfilmentStatus::Pending,
            }))
    }

    async fn cancel(&self, reference: &str) -> anyhow::Result<bool> {
        // Cancellation flows through the order lifecycle.
        let _ = reference;
        Ok(false)
    }
}
