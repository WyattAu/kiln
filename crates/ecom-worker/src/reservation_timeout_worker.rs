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

/// Configuration for the reservation timeout worker.
#[derive(Clone, Debug)]
pub struct ReservationTimeoutConfig {
    /// How often to check for stale reservations.
    pub interval_secs: u64,
    /// Timeout for card/bank payments (minutes).
    pub card_timeout_mins: i64,
    /// Timeout for crypto payments (minutes).
    pub crypto_timeout_mins: i64,
    /// Timeout for Direct Debit payments (minutes) — DD takes 5 days to clear.
    pub dd_timeout_mins: i64,
}

impl Default for ReservationTimeoutConfig {
    fn default() -> Self {
        Self {
            interval_secs: 300, // 5 minutes
            card_timeout_mins: 30,
            crypto_timeout_mins: 120,
            dd_timeout_mins: 6 * 24 * 60, // 6 days
        }
    }
}

/// Worker that releases stock reservations for stale pending orders.
pub struct ReservationTimeoutWorker {
    pool: PgPool,
    config: ReservationTimeoutConfig,
}

impl ReservationTimeoutWorker {
    /// Create a new reservation timeout worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: ReservationTimeoutConfig) -> Self {
        Self { pool, config }
    }

    /// Run the worker loop. Blocks indefinitely.
    pub async fn run(&self) {
        let interval = Duration::from_secs(self.config.interval_secs);
        tracing::info!(
            interval_secs = self.config.interval_secs,
            card_timeout_mins = self.config.card_timeout_mins,
            crypto_timeout_mins = self.config.crypto_timeout_mins,
            "Reservation timeout worker started"
        );

        loop {
            tokio::time::sleep(interval).await;
            if let Err(e) = self.check_and_release().await {
                tracing::error!(error = %e, "Reservation timeout worker error");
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
                  -- Card/bank payments: 30 min timeout
                  (o.payment_method IN ('stripe', 'fena', 'wallid', 'gocardless_ibp', 'bacs_dd', 'paypal')
                   AND o.created_at < NOW() - make_interval(mins => $1::int))
                  OR
                  -- Crypto: 120 min timeout (blockchain confirmations)
                  (o.payment_method = 'crypto'
                   AND o.created_at < NOW() - make_interval(mins => $2::int))
                  OR
                  -- Direct Debit: 6-day timeout (charge takes 5 working days)
                  (o.payment_method = 'gocardless'
                   AND o.created_at < NOW() - make_interval(mins => $3::int))
              )",
        )
        .bind(self.config.card_timeout_mins)
        .bind(self.config.crypto_timeout_mins)
        .bind(self.config.dd_timeout_mins)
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
        let assignments: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
            r"SELECT batch_id, product_variant_id, quantity
              FROM order_items
              WHERE order_id = $1 AND batch_id IS NOT NULL",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await?;

        if assignments.is_empty() {
            return Ok(());
        }

        for (batch_id, variant_id, quantity) in &assignments {
            sqlx::query(
                "UPDATE batches SET remaining_quantity = remaining_quantity + $1, updated_at = now() WHERE id = $2",
            )
            .bind(quantity)
            .bind(batch_id)
            .execute(&self.pool)
            .await?;

            sqlx::query(
                "UPDATE order_items SET batch_id = NULL WHERE order_id = $1 AND batch_id = $2",
            )
            .bind(order_id)
            .bind(batch_id)
            .execute(&self.pool)
            .await?;

            let _ = sqlx::query(
                r"UPDATE product_variants SET stock = (
                    SELECT COALESCE(SUM(b.remaining_quantity), 0)
                    FROM batches b
                    WHERE b.product_variant_id = $1 AND b.status = 'active' AND b.deleted_at IS NULL
                  ), updated_at = now()
                  WHERE id = $1",
            )
            .bind(variant_id)
            .execute(&self.pool)
            .await;
        }

        Ok(())
    }
}
