//! Reservation timeout worker — releases stock for stale pending orders.
//!
//! Runs periodically and releases stock reservations for orders stuck in
//! `pending_payment` beyond a configurable timeout. Different timeouts per
//! payment method:
//! - Card/bank payments: 30 minutes
//! - Crypto payments: 120 minutes (blockchain confirmations can take 10-60 min)

use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::stock_release::release_order_reservations;
use crate::worker_lock::WorkerLock;

/// Configuration for the reservation timeout worker.
#[derive(Clone, Debug)]
pub struct ReservationTimeoutConfig {
    /// How often to check for stale reservations.
    pub interval_secs: u64,
    /// Timeout for card payments (minutes).
    pub card_timeout_mins: i64,
    /// Timeout for open-banking rails (fena/wallid) — aligned with the
    /// payment reconciler's horizon: stock is only released when the
    /// provider reports a terminal state (or the horizon lapses), never
    /// on a blind timer while money can still arrive.
    pub bank_rail_timeout_mins: i64,
    /// Timeout for crypto payments (minutes).
    pub crypto_timeout_mins: i64,
    /// Timeout for Direct Debit payments (minutes) — DD takes 5 days to clear.
    pub dd_timeout_mins: i64,
    /// Timeout for payment methods outside the known rail map (minutes) —
    /// e.g. revolut, niftipay. 24h: conservative for any money-in-flight
    /// rail, but finite: the 2026-12-09 audit found unmatched methods
    /// holding stock for months (the never-auto-released gap).
    pub default_timeout_mins: i64,
}

impl Default for ReservationTimeoutConfig {
    fn default() -> Self {
        Self {
            interval_secs: 300, // 5 minutes
            card_timeout_mins: 30,
            bank_rail_timeout_mins: 24 * 60, // 24h — reconciler-aligned
            crypto_timeout_mins: 120,
            dd_timeout_mins: 6 * 24 * 60, // 6 days
            default_timeout_mins: 24 * 60, // 24h for unmapped rails
        }
    }
}

/// Worker that releases stock reservations for stale pending orders.
pub struct ReservationTimeoutWorker {
    pool: PgPool,
    config: ReservationTimeoutConfig,

    worker_lock: Option<WorkerLock>,
}

impl ReservationTimeoutWorker {
    /// Create a new reservation timeout worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: ReservationTimeoutConfig) -> Self {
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

    /// Run the worker loop. Blocks indefinitely.
    pub async fn run(&self) {
        let interval = Duration::from_secs(self.config.interval_secs);
        tracing::info!(
            interval_secs = self.config.interval_secs,
            card_timeout_mins = self.config.card_timeout_mins,
            bank_rail_timeout_mins = self.config.bank_rail_timeout_mins,
            crypto_timeout_mins = self.config.crypto_timeout_mins,
            "Reservation timeout worker started"
        );

        loop {
            tokio::time::sleep(interval).await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("reservation_timeout", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("reservation_timeout: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.check_and_release().await {
                tracing::error!(error = %e, "Reservation timeout worker error");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("reservation_timeout").await;
            }
        }
    }

    /// Check for stale reservations and release them.
    async fn check_and_release(&self) -> Result<(), sqlx::Error> {
        // Find orders with stock reservations that have been pending too long.
        let stale_orders: Vec<(Uuid, String)> = sqlx::query_as(
            r"SELECT o.id, o.payment_method
              FROM orders o
              WHERE o.status = 'pending_payment'
              AND EXISTS (
                  SELECT 1 FROM order_items oi
                  WHERE oi.order_id = o.id AND oi.batch_id IS NOT NULL
              )
              AND (
                  -- Card payments: 30 min timeout
                  (o.payment_method IN ('stripe', 'gocardless_ibp', 'bacs_dd', 'paypal')
                   AND o.created_at < NOW() - make_interval(mins => $1::int))
                  OR
                  -- Open-banking rails: reconciler-aligned 24h horizon —
                  -- the reconciler releases truthfully on terminal states,
                  -- this is only the backstop.
                  (o.payment_method IN ('fena', 'wallid')
                   AND o.created_at < NOW() - make_interval(mins => $4::int))
                  OR
                  -- Crypto: 120 min timeout (blockchain confirmations)
                  (o.payment_method = 'crypto'
                   AND o.created_at < NOW() - make_interval(mins => $2::int))
                  OR
                  -- Direct Debit: 6-day timeout (charge takes 5 working days)
                  (o.payment_method = 'gocardless'
                   AND o.created_at < NOW() - make_interval(mins => $3::int))
                  OR
                  -- Any other method: finite default (never hold forever)
                  (o.payment_method NOT IN ('stripe','gocardless_ibp','bacs_dd','paypal',
                                            'fena','wallid','crypto','gocardless')
                   AND o.created_at < NOW() - make_interval(mins => $5::int))
              )",
        )
        .bind(self.config.card_timeout_mins)
        .bind(self.config.bank_rail_timeout_mins)
        .bind(self.config.crypto_timeout_mins)
        .bind(self.config.dd_timeout_mins)
        .bind(self.config.default_timeout_mins)
        .fetch_all(&self.pool)
        .await?;

        if stale_orders.is_empty() {
            return Ok(());
        }

        tracing::info!(
            count = stale_orders.len(),
            "Found stale stock reservations to release"
        );

        for (order_id, payment_method) in &stale_orders {
            match self.release_reservation(*order_id).await {
                Ok(()) => {
                    tracing::info!(
                        order_id = %order_id,
                        payment_method = %payment_method,
                        "Released stale stock reservation"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        order_id = %order_id,
                        "Failed to release stale reservation"
                    );
                }
            }
        }

        Ok(())
    }

    /// Release stock reservation for a single order (return stock to batches).
    async fn release_reservation(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        let _ = release_order_reservations(&self.pool, order_id).await?;
        Ok(())
    }
}
