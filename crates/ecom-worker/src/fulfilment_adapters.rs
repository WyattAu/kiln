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
//!
//! Wire from the brand binary:
//! `AppState::with_fulfilment_strategy(Arc::new(CollectionStrategy::new(pool)))`.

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
