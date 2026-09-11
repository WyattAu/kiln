//! Scheduled-order releaser worker (Wave E2: order-ahead + slots).
//!
//! Scheduled orders sit in `paid` with `scheduled_for` set; the kitchen
//! should start prep at `scheduled_for − vendor prep_minutes`. Each
//! cycle claims due orders exactly once (`scheduled_release_notified_at
//! IS NULL` → `now()`, one atomic UPDATE), then wakes live boards with
//! a `pg_notify` on the `orders` channel (the realtime bridge forwards
//! it to SSE watchers; polling boards self-heal anyway).
//!
//! Due = `scheduled_for − prep_minutes <= now()`. Orders without a
//! vendor row (operator-direct) use a zero prep fallback.

use crate::worker_lock::WorkerLock;
use anyhow::Result;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;
use uuid::Uuid;

/// Configuration for the scheduled-order releaser.
#[derive(Debug, Clone)]
pub struct ReleaserConfig {
    /// Cycle interval seconds. Default 60 s — a missed window only
    /// delays the release ping by one cycle; the boards compute the
    /// Scheduled stage from `scheduled_for` regardless.
    pub interval_secs: u64,
}

impl Default for ReleaserConfig {
    fn default() -> Self {
        Self { interval_secs: 60 }
    }
}

/// The scheduled-order releaser worker.
#[derive(Clone)]
pub struct ScheduledOrderReleaser {
    pool: PgPool,
    config: ReleaserConfig,
    worker_lock: Option<WorkerLock>,
}

impl ScheduledOrderReleaser {
    /// Create a new worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: ReleaserConfig) -> Self {
        Self {
            pool,
            config,
            worker_lock: None,
        }
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run indefinitely at the configured interval.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting scheduled-order releaser"
        );
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("scheduled_order_releaser", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("scheduled_order_releaser: lock held elsewhere, skipping");
                continue;
            }
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "scheduled order release cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("scheduled_order_releaser").await;
            }
        }
    }

    /// One cycle: claim due orders and wake their watchers. Returns the
    /// number released.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn run_cycle(&self) -> Result<usize, sqlx::Error> {
        // Atomic claim: only un-notified scheduled orders whose prep
        // window has opened. LEFT JOIN + `COALESCE(prep,0)` covers
        // operator-direct orders with no vendor row.
        let due: Vec<(Uuid, String)> = sqlx::query_as(
            r"UPDATE orders o
              SET scheduled_release_notified_at = now()
              FROM (SELECT o2.id FROM orders o2 LEFT JOIN vendors v ON v.id = o2.vendor_id
                    WHERE o2.scheduled_for IS NOT NULL
                      AND o2.scheduled_release_notified_at IS NULL
                      AND o2.status = 'paid'
                      AND o2.scheduled_for - make_interval(mins => COALESCE(v.prep_minutes, 0)) <= now()) due
              WHERE o.id = due.id
              RETURNING o.id, o.status",
        )
        .fetch_all(&self.pool)
        .await?;
        for (id, status) in &due {
            let payload = serde_json::json!({"order_id": id, "status": status}).to_string();
            if let Err(e) = sqlx::query("SELECT pg_notify('orders', $1)")
                .bind(&payload)
                .execute(&self.pool)
                .await
            {
                tracing::warn!(order_id = %id, error = %e, "release notify failed (boards self-heal by poll)");
            }
        }
        if !due.is_empty() {
            tracing::info!(released = due.len(), "scheduled orders released to kitchen");
        }
        Ok(due.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_to_one_minute() {
        assert_eq!(ReleaserConfig::default().interval_secs, 60);
    }
}
