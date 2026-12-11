//! Batch expiry auto-transition background worker.
//!
//! Periodically finds batches where `status = 'active' AND expiry_date < CURRENT_DATE`
//! and transitions them to `expired` via the existing `update_batch_status_with_history`
//! endpoint. This ensures expired batches are automatically locked out of inventory
//! and the public shop, rather than relying on operator vigilance.
//!
//! The worker uses `user_id = "expiry_worker"` for audit trail attribution.

use crate::worker_lock::WorkerLock;
use anyhow::{Context, Result};
use ecom_db::repositories::batch_repo::BatchRepo;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;

/// Configuration for the batch expiry worker.
#[derive(Debug, Clone)]
pub struct BatchExpiryConfig {
    /// How often the worker runs (in hours).
    pub interval_hours: u64,
}

impl Default for BatchExpiryConfig {
    fn default() -> Self {
        Self { interval_hours: 1 }
    }
}

/// Worker that auto-transitions expired active batches to `expired`.
#[derive(Clone)]
pub struct BatchExpiryWorker {
    pool: PgPool,
    config: BatchExpiryConfig,

    worker_lock: Option<WorkerLock>,
}

impl BatchExpiryWorker {
    /// Create a new batch expiry worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: BatchExpiryConfig) -> Self {
        Self {
            pool,
            config,
            worker_lock: None,
        }
    }

    /// Run the batch expiry worker loop indefinitely.
    ///
    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Should be spawned as a background tokio task.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_hours * 3600));

        tracing::info!(
            interval_hours = self.config.interval_hours,
            "Starting batch expiry worker"
        );

        // Consume the immediate first tick: don't burst a full expiry pass
        // at boot (avoids the restart -> heavy cycle -> OOM -> restart loop).
        interval.tick().await;
        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("batch_expiry", self.config.interval_hours * 7200)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("batch_expiry: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Batch expiry cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("batch_expiry").await;
            }
        }
    }

    /// Execute one batch expiry cycle.
    ///
    /// Finds all active batches whose `expiry_date` has passed, transitions
    /// each to `expired`, and returns the count of transitions performed.
    pub async fn run_cycle(&self) -> Result<u64> {
        let repo = BatchRepo::new(self.pool.clone());

        // list_expiring(0) returns active, non-deleted batches with
        // expiry_date <= CURRENT_DATE + 0 days, i.e. already expired.
        let expired = repo
            .list_expiring(0)
            .await
            .context("Failed to list expired batches")?;

        let mut count: u64 = 0;
        for batch in &expired {
            match repo
                .update_batch_status_with_history(batch.id, "expired", "expiry_worker")
                .await
            {
                Ok(_) => {
                    count += 1;
                    tracing::info!(
                        batch_id = %batch.id,
                        batch_number = %batch.batch_number,
                        "Auto-expired batch"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        batch_id = %batch.id,
                        batch_number = %batch.batch_number,
                        error = %e,
                        "Failed to auto-expire batch"
                    );
                }
            }
        }

        if count > 0 {
            tracing::info!(count, total = expired.len(), "Batch expiry cycle complete");
        }

        // Refresh variant stock after transitions so the public shop
        // immediately reflects the stock reduction.
        if count > 0
            && let Err(e) = repo.recalculate_variant_stock().await
        {
            tracing::warn!(error = %e, "Failed to recalculate variant stock after expiry transitions");
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_expiry_config_default() {
        let config = BatchExpiryConfig::default();
        assert_eq!(config.interval_hours, 1);
    }
}
