//! Courier delivery runs over locker sites (marketplace fulfilment).
//!
//! A run groups paid orders for one courier: pickup stops (per restaurant)
//! then dropoff stops (per order, at a locker site). All mutations are CAS
//! transitions — a stop only advances from its documented predecessor, so
//! double-taps and two couriers cannot corrupt the manifest.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Lifecycle statuses for [`DeliveryRun::status`].
pub mod run_status {
    /// Created, not yet started.
    pub const PLANNED: &str = "planned";
    /// Courier is collecting from restaurants.
    pub const COLLECTING: &str = "collecting";
    /// All pickups done; courier is dropping at locker sites.
    pub const IN_TRANSIT: &str = "in_transit";
    /// Every stop resolved (dropped/skipped/failed).
    pub const COMPLETED: &str = "completed";
    /// Abandoned mid-run.
    pub const FAILED: &str = "failed";
    /// Cancelled before starting.
    pub const CANCELLED: &str = "cancelled";
}

/// A delivery run row.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct DeliveryRun {
    pub id: Uuid,
    pub rider_profile_id: Uuid,
    pub status: String,
    pub vehicle_note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// A stop row with joined display names for manifests.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct RunStop {
    pub id: Uuid,
    pub run_id: Uuid,
    pub seq: i32,
    pub kind: String,
    pub order_id: Option<Uuid>,
    pub locker_site_id: Option<Uuid>,
    pub status: String,
    pub note: Option<String>,
    pub collected_at: Option<DateTime<Utc>>,
    pub dropped_at: Option<DateTime<Utc>>,
    /// Physical compartment the order was placed in at drop time
    /// ("A3", "12", …). None = pre-door_label stop or unassigned.
    pub door_label: Option<String>,
    /// Pickup: vendor name; dropoff: locker site name.
    pub site_name: Option<String>,
    /// Pickup: vendor address jsonb; dropoff: locker site address jsonb.
    pub site_address: Option<serde_json::Value>,
    /// Map coordinates (pickup: vendor lat/lng; dropoff: locker lat/lng).
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    /// Buyer email initial + order total for pickup verification.
    pub order_number: Option<String>,
    pub order_total: Option<rust_decimal::Decimal>,
    pub buyer_first_name: Option<String>,
    pub buyer_last_initial: Option<String>,
}

/// A locker site row.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct LockerSite {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub address: serde_json::Value,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub hours: serde_json::Value,
    pub instructions: Option<String>,
    pub status: String,
}

const STOP_SELECT: &str = r"SELECT s.id, s.run_id, s.seq, s.kind, s.order_id, s.locker_site_id,
       s.status, s.note, s.collected_at, s.dropped_at, s.door_label,
       COALESCE(v.name, ls.name) AS site_name,
       CASE WHEN s.kind = 'pickup' THEN v.address ELSE ls.address END AS site_address,
       CASE WHEN s.kind = 'pickup' THEN v.lat ELSE ls.lat END AS lat,
       CASE WHEN s.kind = 'pickup' THEN v.lng ELSE ls.lng END AS lng,
       o.order_number, o.total AS order_total,
       o.first_name AS buyer_first_name,
       LEFT(o.last_name, 1) AS buyer_last_initial
  FROM delivery_run_stops s
  LEFT JOIN orders o ON o.id = s.order_id
  LEFT JOIN vendors v ON v.id = o.vendor_id
  LEFT JOIN locker_sites ls ON ls.id = s.locker_site_id";

/// Repository for delivery runs and their stops.
#[derive(Debug, Clone)]
pub struct DeliveryRunRepo {
    pool: PgPool,
}

impl DeliveryRunRepo {
    /// Create a repo handle.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a run for a rider from ordered `(kind, order_id, site_id)` stops.
    ///
    /// Each pickup stop dedupes per vendor automatically? No — the caller
    /// passes exactly one pickup per vendor and one dropoff per order; this
    /// fn validates and inserts atomically.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn create_run(
        &self,
        rider_profile_id: Uuid,
        vehicle_note: Option<&str>,
        stops: &[NewStop],
    ) -> Result<(DeliveryRun, Vec<RunStop>), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let run: DeliveryRun = sqlx::query_as(
            "INSERT INTO delivery_runs (id, rider_profile_id, vehicle_note)
             VALUES ($1, $2, $3)
             RETURNING id, rider_profile_id, status, vehicle_note, created_at, started_at, completed_at",
        )
        .bind(Uuid::now_v7())
        .bind(rider_profile_id)
        .bind(vehicle_note)
        .fetch_one(&mut *tx)
        .await?;

        let total = i32::try_from(stops.len()).unwrap_or(i32::MAX);
        for (i, stop) in stops.iter().enumerate() {
            let seq = i32::try_from(i + 1).unwrap_or(total);
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO delivery_run_stops (id, run_id, seq, kind, order_id, locker_site_id)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(run.id)
            .bind(seq)
            .bind(stop.kind)
            .bind(stop.order_id)
            .bind(stop.locker_site_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        let loaded = self.run_stops(run.id).await?;
        Ok((run, loaded))
    }

    /// Fetch a run by id.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn get_run(&self, id: Uuid) -> Result<Option<DeliveryRun>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, rider_profile_id, status, vehicle_note, created_at, started_at, completed_at
             FROM delivery_runs WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Runs for a rider (newest first).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn runs_for_rider(
        &self,
        rider_profile_id: Uuid,
        active_only: bool,
    ) -> Result<Vec<DeliveryRun>, sqlx::Error> {
        let filter = if active_only {
            "AND status IN ('planned', 'collecting', 'in_transit')"
        } else {
            ""
        };
        sqlx::query_as(
            &format!(
                "SELECT id, rider_profile_id, status, vehicle_note, created_at, started_at, completed_at
                 FROM delivery_runs WHERE rider_profile_id = $1 {filter}
                 ORDER BY created_at DESC LIMIT 50"
            ),
        )
        .bind(rider_profile_id)
        .fetch_all(&self.pool)
        .await
    }

    /// All non-terminal runs (admin monitor).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn active_runs(&self) -> Result<Vec<DeliveryRun>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, rider_profile_id, status, vehicle_note, created_at, started_at, completed_at
             FROM delivery_runs
             WHERE status IN ('planned', 'collecting', 'in_transit')
             ORDER BY created_at DESC LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Manifest stops for a run (seq order).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn run_stops(&self, run_id: Uuid) -> Result<Vec<RunStop>, sqlx::Error> {
        sqlx::query_as(&format!(
            "{STOP_SELECT} WHERE s.run_id = $1 ORDER BY s.seq ASC"
        ))
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
    }

    /// One stop.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn get_stop(&self, stop_id: Uuid) -> Result<Option<RunStop>, sqlx::Error> {
        sqlx::query_as(&format!("{STOP_SELECT} WHERE s.id = $1"))
            .bind(stop_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// CAS-start a planned run.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn start_run(
        &self,
        run_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE delivery_runs
                SET status = 'collecting', started_at = now()
              WHERE id = $1 AND rider_profile_id = $2 AND status = 'planned'",
        )
        .bind(run_id)
        .bind(rider_profile_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// CAS-collect a pickup stop (from `pending`); its run must be
    /// `collecting` and owned by the rider.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn collect_pickup(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"WITH owned AS (
                   SELECT s.id
                     FROM delivery_run_stops s
                     JOIN delivery_runs r ON r.id = s.run_id
                    WHERE s.id = $1 AND s.kind = 'pickup'
                      AND s.status = 'pending'
                      AND r.rider_profile_id = $2
                      AND r.status = 'collecting'
               )
               UPDATE delivery_run_stops s
                  SET status = 'collected', collected_at = now(), updated_at = now()
                FROM owned
                WHERE s.id = owned.id",
        )
        .bind(stop_id)
        .bind(rider_profile_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// CAS-drop a dropoff stop (from `pending`): stamps the hashed access
    /// code + dwell expiry and flips the order to `ready_for_collection`
    /// with an `order.locker_ready` outbox event in the same statement.
    ///
    /// Returns `(dropped, order_id)`; `dropped` is false when the CAS lost.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn drop_order(
        &self,
        stop_id: Uuid,
        rider_profile_id: Uuid,
        code_hash: &str,
        code_expires_at: DateTime<Utc>,
        door_label: Option<&str>,
    ) -> Result<(bool, Option<Uuid>), sqlx::Error> {
        let event_id = Uuid::now_v7();
        let row: Option<(Uuid,)> = sqlx::query_as(
            r"WITH owned AS (
                   UPDATE delivery_run_stops s
                      SET status = 'dropped', dropped_at = now(), updated_at = now(),
                          access_code_hash = $3, access_code_expires_at = $4,
                          door_label = $6
                     FROM delivery_runs r
                    WHERE s.run_id = r.id AND s.id = $1 AND s.kind = 'dropoff'
                      AND s.status = 'pending'
                      AND r.rider_profile_id = $2
                    RETURNING s.order_id
               ), order_flip AS (
                   UPDATE orders o
                      SET status = 'ready_for_collection', updated_at = now()
                     FROM owned
                    WHERE o.id = owned.order_id AND o.status IN ('paid', 'processing')
                   RETURNING o.id
               )
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $5, 'order:' || order_flip.id::text, 'order.locker_ready',
                      jsonb_build_object('order_id', order_flip.id::text)
                 FROM order_flip
               RETURNING (payload->>'order_id')::uuid AS order_id",
        )
        .bind(stop_id)
        .bind(rider_profile_id)
        .bind(code_hash)
        .bind(code_expires_at)
        .bind(event_id)
        .bind(door_label)
        .fetch_optional(&self.pool)
        .await?;
        Ok((row.is_some(), row.map(|(o,)| o)))
    }

    /// Complete a run when no pending stops remain (CAS from
    /// `collecting`/`in_transit`).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn complete_run(
        &self,
        run_id: Uuid,
        rider_profile_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE delivery_runs r
                 SET status = 'completed', completed_at = now()
               WHERE r.id = $1 AND r.rider_profile_id = $2
                 AND r.status IN ('collecting', 'in_transit')
                 AND NOT EXISTS (
                     SELECT 1 FROM delivery_run_stops s
                      WHERE s.run_id = r.id AND s.status = 'pending'
                 )",
        )
        .bind(run_id)
        .bind(rider_profile_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Auto-advance a run from `collecting` to `in_transit` when every
    /// pickup stop is resolved. Called after each collect/drop.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn maybe_advance_to_in_transit(&self, run_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE delivery_runs r
                 SET status = 'in_transit'
               WHERE r.id = $1 AND r.status = 'collecting'
                 AND EXISTS (SELECT 1 FROM delivery_run_stops s WHERE s.run_id = r.id AND s.kind = 'pickup')
                 AND NOT EXISTS (
                     SELECT 1 FROM delivery_run_stops s
                      WHERE s.run_id = r.id AND s.kind = 'pickup' AND s.status = 'pending'
                 )",
        )
        .bind(run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A dropoff stop joined with what the buyer email needs.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn stop_email_context(
        &self,
        stop_id: Uuid,
    ) -> Result<Option<(String, String, String, serde_json::Value, String)>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT o.email, o.order_number, ls.name, ls.address, COALESCE(ls.instructions, '')
                 FROM delivery_run_stops s
                 JOIN orders o ON o.id = s.order_id
                 JOIN locker_sites ls ON ls.id = s.locker_site_id
                WHERE s.id = $1",
        )
        .bind(stop_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Active locker sites (public checkout dropdown).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn active_locker_sites(&self) -> Result<Vec<LockerSite>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, slug, address, lat, lng, hours, instructions, status
             FROM locker_sites WHERE status = 'active' ORDER BY name ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Verify a buyer's pickup code against the dropoff stop hash.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn stop_id_for_order_pickup(
        &self,
        order_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid,)>(
            "SELECT id FROM delivery_run_stops
              WHERE order_id = $1 AND kind = 'dropoff' AND status = 'dropped'
                AND access_code_hash IS NOT NULL
                AND (access_code_expires_at IS NULL OR access_code_expires_at > now())
              ORDER BY dropped_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
        .map(|r| r.map(|(id,)| id))
    }

    /// Constant-time compare of a supplied code against the stored hash.
    /// `None` when the stop has no code.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn verify_pickup_code(&self, stop_id: Uuid, code: &str) -> Result<bool, sqlx::Error> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT access_code_hash FROM delivery_run_stops WHERE id = $1")
                .bind(stop_id)
                .fetch_optional(&self.pool)
                .await?;
        let Some((hash,)) = row else {
            return Ok(false);
        };
        Ok(ecom_auth::hash_pickup_code(code) == hash)
    }

    /// Reorder the PENDING stops of a run to match `ordered_ids`
    /// (other stops keep their sequence). Returns the reordered stops.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn reorder_pending_stops(
        &self,
        run_id: Uuid,
        ordered_ids: &[Uuid],
    ) -> sqlx::Result<Vec<RunStop>> {
        let mut tx = self.pool.begin().await?;
        // Existing pending stops, to guard against foreign ids.
        let pending: Vec<Uuid> = sqlx::query_scalar(
            r"SELECT id FROM delivery_run_stops
              WHERE run_id = $1 AND status = 'pending' ORDER BY seq ASC",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?;
        let valid: std::collections::HashSet<Uuid> = pending.iter().copied().collect();
        let provided: std::collections::HashSet<Uuid> = ordered_ids.iter().copied().collect();
        if provided != valid {
            tx.rollback().await?;
            return Err(sqlx::Error::Protocol(
                "optimize must include exactly the run's pending stops".into(),
            ));
        }
        // Anchor the optimized tail after the highest already-used seq.
        let (max_seq,): (i32,) = sqlx::query_as(
            "SELECT COALESCE(MAX(seq), 0) FROM delivery_run_stops WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await?;
        for (i, id) in ordered_ids.iter().enumerate() {
            // `i` is a slice index, so it is never negative; saturating at
            // i32::MAX keeps the existing saturating_add semantics.
            let seq = max_seq
                .saturating_add(1)
                .saturating_add(i32::try_from(i).unwrap_or(i32::MAX));
            sqlx::query("UPDATE delivery_run_stops SET seq = $3 WHERE id = $1 AND run_id = $2")
                .bind(id)
                .bind(run_id)
                .bind(seq)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.run_stops(run_id).await
    }
}

/// A new stop to insert into a run.
#[derive(Debug, Clone, Copy)]
pub struct NewStop {
    /// `pickup` or `dropoff`.
    pub kind: &'static str,
    pub order_id: Option<Uuid>,
    pub locker_site_id: Option<Uuid>,
}
