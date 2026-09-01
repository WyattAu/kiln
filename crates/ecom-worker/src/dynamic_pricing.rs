//! Dynamic pricing engine.
//!
//! Background worker that adjusts variant prices based on internal stock
//! levels — no competitor scraping, purely data driven.
//!
//! ## Rules
//! 1. Runs every `interval_secs` (default 1h).
//! 2. For each active variant with `stock > 0`:
//!    - **Low stock** (`stock < low_stock_threshold`): target a scarcity
//!      premium of up to `scarcity_premium_pct`.
//!    - **Excess stock** (`stock > excess_stock_threshold`): target a
//!      clearance discount of up to `clearance_discount_pct`.
//!    - **Normal band**: no change.
//! 3. The price floor is `cost_price + MIN_MARGIN_PCT` (20%); a price is
//!    never pushed below it.
//! 4. The magnitude of any single-cycle change is capped at
//!    `max_adjustment_pct` (default 2%) to prevent wild swings.
//! 5. Every change is logged with its before/after values.
//!
//! All per-variant errors are logged and swallowed — the loop never dies.

#![allow(clippy::too_many_lines)]

use crate::worker_lock::WorkerLock;
use anyhow::Result;
use ecom_db::repositories::product_repo::ProductRepo;
use rust_decimal::Decimal;
use rust_decimal::prelude::*;
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;

/// Minimum gross margin preserved above cost: `cost_price * 1.20`.
const MIN_MARGIN_PCT: f64 = 20.0;

/// One hundred — used to convert percentage fields into Decimal multipliers.
fn hundred() -> Decimal {
    Decimal::new(100, 0)
}

/// Configuration for the dynamic pricing worker.
#[derive(Debug, Clone)]
pub struct DynamicPricingConfig {
    /// How often the worker runs (seconds). Default: `3600` (1h).
    pub interval_secs: u64,
    /// Master switch. Default: `false`.
    pub enabled: bool,
    /// Stock strictly below this is LOW. Default: `10`.
    pub low_stock_threshold: i32,
    /// Stock strictly above this is EXCESS. Default: `200`.
    pub excess_stock_threshold: i32,
    /// Maximum price change per cycle, in percent. Default: `2.0`.
    pub max_adjustment_pct: f64,
    /// Scarcity premium target for low stock, in percent. Default: `10.0`.
    pub scarcity_premium_pct: f64,
    /// Clearance discount target for excess stock, in percent. Default: `5.0`.
    pub clearance_discount_pct: f64,
}

impl Default for DynamicPricingConfig {
    fn default() -> Self {
        Self {
            interval_secs: 3600,
            enabled: false,
            low_stock_threshold: 10,
            excess_stock_threshold: 200,
            max_adjustment_pct: 2.0,
            scarcity_premium_pct: 10.0,
            clearance_discount_pct: 5.0,
        }
    }
}

/// The dynamic pricing worker.
#[derive(Clone)]
pub struct DynamicPricingWorker {
    pool: PgPool,
    config: DynamicPricingConfig,

    worker_lock: Option<WorkerLock>,
}

impl DynamicPricingWorker {
    /// Create a new dynamic pricing worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: DynamicPricingConfig) -> Self {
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

    /// Run the pricing loop. Exits immediately when `enabled` is `false`.
    pub async fn run(&self) -> Result<()> {
        if !self.config.enabled {
            tracing::info!("Dynamic pricing disabled (DYNAMIC_PRICING_ENABLED=false); worker idle");
            return Ok(());
        }

        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            low = self.config.low_stock_threshold,
            excess = self.config.excess_stock_threshold,
            max_pct = self.config.max_adjustment_pct,
            "Starting dynamic pricing worker"
        );

        // Consume the immediate first tick: don't burst a full pricing pass
        // at boot (avoids the restart -> heavy cycle -> OOM -> restart loop).
        interval.tick().await;
        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("dynamic_pricing", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("dynamic_pricing: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Dynamic pricing worker cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("dynamic_pricing").await;
            }
        }
    }

    /// Execute one pricing cycle. Returns the number of variants repriced.
    ///
    /// All errors are logged and swallowed — the cycle always returns `Ok`.
    pub async fn run_cycle(&self) -> Result<usize> {
        let repo = ProductRepo::new(self.pool.clone());
        let variants = match repo.list_active_variants_with_stock().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!(error = %e, "Dynamic pricing: failed to load variants");
                return Ok(0);
            }
        };

        if variants.is_empty() {
            tracing::debug!("Dynamic pricing: no in-stock variants; nothing to do");
            return Ok(0);
        }

        let mut changed = 0usize;
        for (variant, cost_price) in &variants {
            let Some(new_price) =
                calculate_adjusted_price(variant.price, variant.stock, *cost_price, &self.config)
            else {
                continue;
            };

            tracing::info!(
                variant_id = %variant.id,
                sku = %variant.sku,
                stock = variant.stock,
                before = %variant.price,
                after = %new_price,
                "Dynamic pricing: adjusting variant price"
            );

            if let Err(e) = repo.update_variant_price(variant.id, new_price).await {
                tracing::warn!(
                    variant_id = %variant.id,
                    error = %e,
                    "Dynamic pricing: failed to update variant price"
                );
                continue;
            }
            changed += 1;
        }

        if changed > 0 {
            tracing::info!(
                evaluated = variants.len(),
                changed,
                "Dynamic pricing cycle complete"
            );
        }

        Ok(changed)
    }
}

/// Convert an `f64` percentage (configuration input) into a `Decimal`.
///
/// Percentages arrive from configuration as `f64`; they are never used for
/// monetary arithmetic directly — they are only converted to `Decimal`
/// multipliers here. Returns `Decimal::ZERO` for NaN/inf.
fn pct_to_decimal(pct: f64) -> Decimal {
    Decimal::from_f64(pct).unwrap_or(Decimal::ZERO)
}

/// Compute the adjusted price for a variant, given its current state.
///
/// Returns:
/// - `None` when no adjustment is warranted (normal stock band, or the
///   computed price rounds back to the current price).
/// - `Some(new_price)` otherwise.
///
/// Invariants:
/// - `new_price >= cost_price * (1 + MIN_MARGIN_PCT/100)` when `cost_price`
///   is `Some`.
/// - `|new_price - current_price| / current_price <= max_adjustment_pct`.
pub fn calculate_adjusted_price(
    current_price: Decimal,
    stock: i32,
    cost_price: Option<Decimal>,
    config: &DynamicPricingConfig,
) -> Option<Decimal> {
    if current_price <= Decimal::ZERO {
        return None;
    }

    // Determine the uncapped target based on the stock band.
    let target = stock_target(current_price, stock, config)?;

    // Cap the per-cycle change at `max_adjustment_pct`.
    let max_adj = pct_to_decimal(config.max_adjustment_pct) / hundred();
    let ceiling = current_price * (Decimal::ONE + max_adj);
    let floor_cap = current_price * (Decimal::ONE - max_adj);
    let capped = if target > current_price {
        target.min(ceiling)
    } else {
        target.max(floor_cap)
    };

    // Hard margin floor: never below cost + MIN_MARGIN_PCT.
    let final_price = margin_floor(cost_price).map_or(capped, |f| capped.max(f));

    let rounded = final_price.round_dp(2);
    if rounded == current_price.round_dp(2) {
        None
    } else {
        Some(rounded)
    }
}

/// Map a stock level to an uncapped target price, or `None` for the normal
/// band (no change).
fn stock_target(
    current_price: Decimal,
    stock: i32,
    config: &DynamicPricingConfig,
) -> Option<Decimal> {
    if stock > 0 && stock < config.low_stock_threshold {
        let premium = pct_to_decimal(config.scarcity_premium_pct) / hundred();
        Some(current_price * (Decimal::ONE + premium))
    } else if stock > config.excess_stock_threshold {
        let discount = pct_to_decimal(config.clearance_discount_pct) / hundred();
        Some(current_price * (Decimal::ONE - discount))
    } else {
        None
    }
}

/// Compute the absolute price floor: `cost_price * (1 + MIN_MARGIN_PCT/100)`.
fn margin_floor(cost_price: Option<Decimal>) -> Option<Decimal> {
    let cost = cost_price?;
    let margin = pct_to_decimal(MIN_MARGIN_PCT) / hundred();
    Some(cost * (Decimal::ONE + margin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DynamicPricingConfig {
        DynamicPricingConfig {
            interval_secs: 3600,
            enabled: true,
            low_stock_threshold: 10,
            excess_stock_threshold: 200,
            max_adjustment_pct: 2.0,
            scarcity_premium_pct: 10.0,
            clearance_discount_pct: 5.0,
        }
    }

    #[test]
    fn low_stock_increases_price() {
        // stock 5 < 10 (low), target +10% capped at +2% → 102.00.
        let new = calculate_adjusted_price(dec(100), 5, None, &cfg());
        assert_eq!(new, Some(dec(102)));
        assert!(new.unwrap() > dec(100));
    }

    #[test]
    fn excess_stock_decreases_price() {
        // stock 300 > 200 (excess), target -5% capped at -2% → 98.00.
        let new = calculate_adjusted_price(dec(100), 300, None, &cfg());
        assert_eq!(new, Some(dec(98)));
        assert!(new.unwrap() < dec(100));
    }

    #[test]
    fn normal_stock_returns_none() {
        // 10..=200 is the normal band.
        assert_eq!(calculate_adjusted_price(dec(100), 10, None, &cfg()), None);
        assert_eq!(calculate_adjusted_price(dec(100), 200, None, &cfg()), None);
        assert_eq!(calculate_adjusted_price(dec(100), 100, None, &cfg()), None);
    }

    #[test]
    fn price_never_below_cost_plus_margin() {
        // cost 100 → floor = 120. current 121, excess: target -5% = 114.95,
        // cap floor 118.58, margin floor 120 → final 120.00.
        let new = calculate_adjusted_price(dec(121), 300, Some(dec(100)), &cfg());
        assert_eq!(new, Some(dec(120)));
        assert!(new.unwrap() >= dec(120));
    }

    #[test]
    fn price_floor_protects_even_when_cap_would_undershoot() {
        // cost 95 → floor = 114. current 116, excess → cap floor 113.68,
        // margin floor 114 → final 114.00.
        let new = calculate_adjusted_price(dec(116), 500, Some(dec(95)), &cfg());
        assert_eq!(new, Some(dec(114)));
    }

    #[test]
    fn adjustment_capped_at_max_pct_for_increase() {
        // Huge scarcity premium (50%) still moves only 2%.
        let mut config = cfg();
        config.scarcity_premium_pct = 50.0;
        let new = calculate_adjusted_price(dec(100), 1, None, &config).unwrap();
        assert_eq!(new, dec(102));
        let change_pct = (new - dec(100)) / dec(100) * hundred();
        assert!(change_pct <= dec(2));
    }

    #[test]
    fn adjustment_capped_at_max_pct_for_decrease() {
        let mut config = cfg();
        config.clearance_discount_pct = 50.0;
        let new = calculate_adjusted_price(dec(100), 1000, None, &config).unwrap();
        assert_eq!(new, dec(98));
        let change_pct = (dec(100) - new) / dec(100) * hundred();
        assert!(change_pct <= dec(2));
    }

    #[test]
    fn zero_stock_not_adjusted() {
        // stock 0 is neither low (>0 guard) nor excess → None.
        assert_eq!(calculate_adjusted_price(dec(100), 0, None, &cfg()), None);
    }

    #[test]
    fn zero_or_negative_price_not_adjusted() {
        assert_eq!(
            calculate_adjusted_price(Decimal::ZERO, 5, None, &cfg()),
            None
        );
    }

    #[test]
    fn no_change_when_already_at_target_rounds_to_none() {
        // A 2% decrease on 100 → 98.00 is a real change, not None.
        // But verify the no-op path: current exactly equal to a rounded cap
        // (current 102, low stock → cap 104.04, target 112.2 → 104.04, change).
        // Use normal band to confirm None propagation instead.
        assert_eq!(calculate_adjusted_price(dec(102), 100, None, &cfg()), None);
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact constant defaults
    fn config_default_matches_spec() {
        let c = DynamicPricingConfig::default();
        assert!(!c.enabled);
        assert_eq!(c.interval_secs, 3600);
        assert_eq!(c.low_stock_threshold, 10);
        assert_eq!(c.excess_stock_threshold, 200);
        assert_eq!(c.max_adjustment_pct, 2.0);
        assert_eq!(c.scarcity_premium_pct, 10.0);
        assert_eq!(c.clearance_discount_pct, 5.0);
    }

    #[test]
    fn config_clone_debug() {
        let c = cfg();
        let cloned = c.clone();
        assert_eq!(c.low_stock_threshold, cloned.low_stock_threshold);
        assert!(format!("{c:?}").contains("DynamicPricingConfig"));
    }

    #[test]
    fn margin_floor_helper() {
        assert_eq!(margin_floor(Some(dec(100))), Some(dec(120)));
        assert_eq!(margin_floor(Some(dec(50))), Some(dec(60)));
        assert_eq!(margin_floor(None), None);
    }

    #[test]
    fn pct_to_decimal_handles_invalid() {
        assert_eq!(pct_to_decimal(10.0), dec(10));
        assert_eq!(pct_to_decimal(f64::NAN), Decimal::ZERO);
        assert_eq!(pct_to_decimal(f64::INFINITY), Decimal::ZERO);
    }

    /// Helper: build a `Decimal` from an integer-like value.
    fn dec<T: Into<i64>>(v: T) -> Decimal {
        Decimal::from(v.into())
    }
}
