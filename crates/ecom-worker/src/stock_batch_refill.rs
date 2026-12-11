//! Stock batch auto-refill worker (marketplace food ops).
//!
//! Food-dish stock lives in dated `batches` rows (FIFO reservation
//! consumes `remaining_quantity`, filtered by expiry). The launch seed
//! gives every vendor variant a 7-day batch; without this worker every
//! dish silently 86s itself a week into the pilot.
//!
//! Each cycle: for every active variant of a VENDOR product with no
//! unexpired active batch, roll a fresh dated batch topped up to the
//! variant's stock. Variants with a live batch are left alone — quantity
//! management mid-life stays the kitchen's concern; this worker exists
//! to kill the expiry cliff. Vendor products only (KP untouched), and
//! brand binaries register it behind their own gates — double isolation.

use crate::worker_lock::WorkerLock;
use anyhow::Result;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;

/// Configuration for the stock batch refill worker.
#[derive(Debug, Clone)]
pub struct RefillConfig {
    /// Cycle interval seconds. Default 6 h — idempotent, so a missed or
    /// overlapping window self-heals well before the daily cliff.
    pub interval_secs: u64,
    /// Batch shelf life in days.
    pub shelf_days: i32,
}

impl Default for RefillConfig {
    fn default() -> Self {
        Self {
            interval_secs: 6 * 3600,
            shelf_days: 7,
        }
    }
}

/// One planned batch insert (pure — unit-testable without a database).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedBatch {
    /// Variant receiving the fresh batch.
    pub variant_id: uuid::Uuid,
    /// Dated, deterministic batch number (`HB-YYYYMMDD-<variant8>`).
    pub batch_number: String,
    /// Top-up quantity (the variant's configured stock).
    pub quantity: i32,
    /// Shelf life in days.
    pub shelf_days: i32,
}

/// Decide which variants need a fresh batch and plan the inserts.
///
/// A candidate is skipped when `remaining stock <= 0` (delisted or sold
/// to zero — restocking is the operator's act, not ours).
#[must_use]
pub fn plan_refills(
    candidates: &[(uuid::Uuid, i32, chrono::NaiveDate)],
    today: chrono::NaiveDate,
    shelf_days: i32,
) -> Vec<PlannedBatch> {
    candidates
        .iter()
        .filter(|(_, stock, _)| *stock > 0)
        .map(|(variant_id, stock, _)| PlannedBatch {
            batch_number: format!(
                "HB-{}-{}",
                today.format("%Y%m%d"),
                &variant_id.simple().to_string()[..8]
            ),
            variant_id: *variant_id,
            quantity: *stock,
            shelf_days,
        })
        .collect()
}

/// The stock batch refill worker.
#[derive(Clone)]
pub struct StockBatchRefillWorker {
    pool: PgPool,
    config: RefillConfig,
    worker_lock: Option<WorkerLock>,
}

impl StockBatchRefillWorker {
    /// Create a new worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: RefillConfig) -> Self {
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
            "Starting stock batch refill worker"
        );
        // First tick fires immediately — consume it; the seed already
        // populated current batches and the cycle is idempotent anyway.
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("stock_batch_refill", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("stock_batch_refill: lock held elsewhere, skipping");
                continue;
            }
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "stock batch refill cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("stock_batch_refill").await;
            }
        }
    }

    /// One cycle: find vendor variants with no unexpired active batch and
    /// roll fresh dated batches for them. Returns the number rolled.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn run_cycle(&self) -> Result<usize> {
        // No `batches` table (non-batch deployment) → nothing to do.
        let exists: Option<(bool,)> =
            sqlx::query_as("SELECT to_regclass('public.batches') IS NOT NULL")
                .fetch_one(&self.pool)
                .await
                .ok();
        if !exists.is_some_and(|(t,)| t) {
            return Ok(0);
        }

        // Active vendor variants with no unexpired active batch.
        // The date comparison uses the deployment's local offset so the
        // "still valid today" window matches kitchen hours.
        let offset = ecom_core::tenancy::local_utc_offset_hours();
        let rows: Vec<(uuid::Uuid, String, i32)> = sqlx::query_as(
            r"SELECT v.id, v.name, v.stock
                 FROM product_variants v
                 JOIN products p ON p.id = v.product_id
                WHERE p.vendor_id IS NOT NULL
                  AND p.is_active = true
                  AND v.is_active = true
                  AND v.stock > 0
                  AND NOT EXISTS (
                      SELECT 1 FROM batches b
                       WHERE b.product_variant_id = v.id
                         AND b.status = 'active'
                         AND b.remaining_quantity > 0
                         AND (b.expiry_date IS NULL
                              OR b.expiry_date > (now() + make_interval(hours => $1))::date)
                  )",
        )
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        if rows.is_empty() {
            return Ok(0);
        }

        let today = (chrono::Utc::now() + chrono::Duration::hours(i64::from(offset))).date_naive();
        let candidates: Vec<(uuid::Uuid, i32, chrono::NaiveDate)> = rows
            .iter()
            .map(|(id, _name, stock)| (*id, *stock, today))
            .collect();
        let planned = plan_refills(&candidates, today, self.config.shelf_days);

        let mut rolled = 0usize;
        for batch in &planned {
            let result = sqlx::query(
                r"INSERT INTO batches
                       (batch_number, product_variant_id, quantity, remaining_quantity,
                        cost_price, expiry_date, status, notes)
                   VALUES ($1, $2, $3, $3, 0,
                           $4::date + $5::int, 'active', 'auto-refill')",
            )
            .bind(&batch.batch_number)
            .bind(batch.variant_id)
            .bind(batch.quantity)
            .bind(today)
            .bind(batch.shelf_days)
            .execute(&self.pool)
            .await;
            match result {
                Ok(_) => rolled += 1,
                // Unique batch_number collision → another instance won the
                // race; idempotent by design.
                Err(e) => {
                    tracing::warn!(error = %e, batch = %batch.batch_number, "refill insert skipped");
                }
            }
        }
        if rolled > 0 {
            tracing::info!(rolled, "stock batches auto-refilled");
        }
        Ok(rolled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn plans_only_positive_stock() {
        let today = d(2026, 9, 5);
        let a = uuid::uuid!("0197b7d2-0000-7000-8000-00000000000a");
        let b = uuid::uuid!("0197b7d2-0000-7000-8000-00000000000b");
        let planned = plan_refills(&[(a, 100, today), (b, 0, today)], today, 7);
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].variant_id, a);
        assert_eq!(planned[0].quantity, 100);
    }

    #[test]
    fn batch_number_is_dated_and_deterministic() {
        let today = d(2026, 9, 5);
        let a = uuid::uuid!("0197b7d2-0000-7000-8000-00000000000a");
        let planned = plan_refills(&[(a, 50, today)], today, 7);
        assert!(planned[0].batch_number.starts_with("HB-20260905-"));
        assert_eq!(planned[0].batch_number.len(), "HB-20260905-".len() + 8);
        let again = plan_refills(&[(a, 50, today)], today, 7);
        assert_eq!(planned[0].batch_number, again[0].batch_number);
    }
}
