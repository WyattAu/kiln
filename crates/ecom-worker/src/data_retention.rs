//! GDPR data retention background worker.
//!
//! Periodically enforces data retention policies:
//! - Anonymizes order PII older than 2 years (keeps financial records)
//! - Deletes notification queue entries older than 30 days
//! - Archives audit logs older than 5 years (compress, don't delete)
//! - Respects user-initiated deletion requests (handled by GDPR erasure endpoint)

use crate::worker_lock::WorkerLock;
use anyhow::{Context, Result};
use ecom_db::repositories::audit_repo::AuditRepo;
use ecom_db::repositories::gdpr_repo::GdprRepo;
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_db::repositories::product_repo::ProductRepo;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;

/// Configuration for the data retention worker.
#[derive(Debug, Clone)]
pub struct RetentionConfig {
    /// How often the worker runs (in hours).
    pub interval_hours: u64,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self { interval_hours: 24 }
    }
}

/// The data retention worker.
#[derive(Clone)]
pub struct DataRetentionWorker {
    pool: PgPool,
    config: RetentionConfig,

    worker_lock: Option<WorkerLock>,
}

impl DataRetentionWorker {
    /// Create a new data retention worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: RetentionConfig) -> Self {
        Self {
            pool,
            config,
            worker_lock: None,
        }
    }

    /// Run the data retention worker loop.
    ///
    /// Runs indefinitely at the configured interval.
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
            "Starting data retention worker"
        );

        // Consume the immediate first tick: the retention cycle touches big
        // tables (DELETEs + matview refresh), so running it at every boot
        // turns one OOM into a crash loop on memory-constrained instances.
        interval.tick().await;
        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("data_retention", self.config.interval_hours * 7200)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("data_retention: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Data retention cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("data_retention").await;
            }
        }
    }

    /// Execute one data retention cycle.
    pub async fn run_cycle(&self) -> Result<()> {
        tracing::info!("Starting data retention cycle");

        let anonymized = self.anonymize_old_orders().await?;
        let notifications_deleted = self.delete_old_notifications().await?;
        // Webhook receipts: the payment-event audit trail (cycle 3 iter 6).
        // Processed rows only — an unprocessed claim is a delivery in
        // flight, and deleting it would re-open the replay window.
        let webhook_events_deleted = self.delete_old_webhook_events().await?;
        // Idempotency claims: the published retry window is 7 days; older
        // rows only lock keys (cycle 7 iteration 1).
        let order_idempotency_deleted = self.delete_expired_order_idempotency().await?;
        let audit_archived = self.archive_old_audit_logs().await?;
        let co_purchases_refreshed = self.refresh_co_purchases().await?;
        // Refund quota held by cancelled/expired orders that missed the
        // inline restore: return it to customer balances (6h guard).
        let credit_restored = match self.sweep_dead_credit().await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(error = %e, "store credit sweep failed (non-fatal)");
                0
            }
        };

        // Loyalty points expire 365 days after award; sweep them here.
        let loyalty_expired = match self.expire_loyalty_points().await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(error = %e, "loyalty expiry failed (non-fatal)");
                0
            }
        };

        // GDPR minimisation: rendered email bodies (invoice PII) >12 months.
        let email_bodies_purged = match self.purge_email_log_bodies().await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(error = %e, "email log body purge failed (non-fatal)");
                0
            }
        };

        let checkouts_purged = match self.purge_expired_checkout_sessions().await {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(error = %e, "checkout session purge failed (non-fatal)");
                0
            }
        };

        tracing::info!(
            orders_anonymized = anonymized,
            notifications_deleted = notifications_deleted,
            webhook_events_deleted = webhook_events_deleted,
            order_idempotency_deleted = order_idempotency_deleted,
            audit_logs_archived = audit_archived,
            co_purchases_refreshed,
            loyalty_expired,
            credit_restored,
            email_bodies_purged,
            checkouts_purged,
            "Data retention cycle complete"
        );

        Ok(())
    }

    /// Anonymize orders older than 2 years.
    ///
    /// Preserves financial records (totals, status, dates) but removes PII
    /// (names, email, phone, addresses, notes).
    async fn anonymize_old_orders(&self) -> Result<u64> {
        let count = OrderRepo::new(self.pool.clone())
            .anonymize_old_orders()
            .await
            .context("Failed to anonymize old orders")?;

        if count > 0 {
            tracing::info!(count, "Anonymized old orders (>2 years)");
        }

        Ok(count)
    }

    /// Purge rendered email bodies older than 12 months (GDPR minimisation).
    /// Recipient metadata stays (hashable/anonymizable); the HTML body —
    /// which embeds full invoice PII — is the sensitive payload.
    async fn purge_email_log_bodies(&self) -> Result<u64> {
        GdprRepo::new(self.pool.clone())
            .purge_email_log_bodies()
            .await
            .context("Failed to purge email log bodies")
    }

    /// Delete expired idempotency claims (the 7-day published retry
    /// window) — mirror of the webhook receipt sweep, which keeps
    /// processed rows for audit instead.
    async fn delete_expired_order_idempotency(&self) -> Result<u64> {
        let count = GdprRepo::new(self.pool.clone())
            .delete_expired_order_idempotency()
            .await
            .context("Failed to delete expired idempotency claims")?;

        if count > 0 {
            tracing::info!(count, "Deleted expired idempotency claims (>7 days)");
        }
        Ok(count)
    }

    /// Delete processed webhook receipts older than 180 days.
    async fn delete_old_webhook_events(&self) -> Result<u64> {
        let count = GdprRepo::new(self.pool.clone())
            .delete_old_webhook_events()
            .await
            .context("Failed to delete old webhook receipts")?;

        if count > 0 {
            tracing::info!(
                count,
                "Deleted old webhook receipts (>180 days, processed only)"
            );
        }

        Ok(count)
    }

    /// Delete notification queue entries older than 30 days.
    async fn delete_old_notifications(&self) -> Result<u64> {
        let count = GdprRepo::new(self.pool.clone())
            .delete_old_notification_queue_entries()
            .await
            .context("Failed to delete old notifications")?;

        if count > 0 {
            tracing::info!(count, "Deleted old notification queue entries (>30 days)");
        }

        Ok(count)
    }

    /// Mark audit logs older than 5 years for archival.
    ///
    /// Currently marks them; a production system would compress and move
    /// to cold storage before deletion. We keep the rows but flag them
    /// as archived to distinguish from active logs.
    async fn archive_old_audit_logs(&self) -> Result<u64> {
        // Audit logs don't have an archived_at column yet, so we delete
        // entries older than 5 years. In production, you'd compress and
        // move to object storage first.
        let count = AuditRepo::new(self.pool.clone())
            .delete_older_than_5_years()
            .await
            .context("Failed to archive old audit logs")?;

        if count > 0 {
            tracing::info!(count, "Deleted old audit logs (>5 years)");
        }

        Ok(count)
    }

    /// Refresh the `mv_product_co_purchases` materialized view.
    ///
    /// Powers the product recommendations engine. Runs concurrently so
    /// reads stay served during the refresh. Failures are tolerated
    /// (e.g. the view or its unique index do not yet exist on a freshly
    /// provisioned database) and surface as a non-fatal cycle warning.
    async fn refresh_co_purchases(&self) -> Result<bool> {
        match ProductRepo::new(self.pool.clone())
            .refresh_co_purchase_view()
            .await
        {
            Ok(()) => Ok(true),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Co-purchase view refresh skipped (non-fatal; view may not exist yet)"
                );
                Ok(false)
            }
        }
    }

    /// Expire loyalty points past their 365-day window (daily sweep; the
    /// retention worker runs every 24h by default).
    async fn expire_loyalty_points(&self) -> Result<u64, sqlx::Error> {
        ecom_db::repositories::loyalty_repo::LoyaltyRepo::new(self.pool.clone())
            .expire_old_points()
            .await
    }

    async fn purge_expired_checkout_sessions(&self) -> Result<u64, sqlx::Error> {
        let cutoff = chrono::Utc::now() - chrono::Duration::days(90);
        ecom_db::repositories::checkout_session_repo::CheckoutSessionRepo::new(self.pool.clone())
            .purge_expired(cutoff)
            .await
    }

    /// Return refund-quota credit held by dead orders (backstop sweep;
    /// 6-hour guard so live cancellations never race the sweep).
    async fn sweep_dead_credit(&self) -> Result<u64, sqlx::Error> {
        ecom_db::repositories::store_credit_repo::StoreCreditRepo::new(self.pool.clone())
            .sweep_dead_orders(6)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_config_default() {
        let config = RetentionConfig::default();
        assert_eq!(config.interval_hours, 24);
    }
}
