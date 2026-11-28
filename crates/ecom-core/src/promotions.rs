//! Sitewide (codeless) promotion rules evaluated at order creation.
//!
//! These functions are pure — no database, no clock, no I/O — so the money
//! math is unit-testable without infrastructure. Callers pass the
//! pre-discount merchandise subtotal (shipping excluded) already computed
//! from database prices, plus the parsed brand configuration.

use crate::brand_config::BrandConfig;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;

/// Compute the Black Friday discount for an order.
///
/// Returns `Decimal::ZERO` unless every condition holds: the offer is
/// enabled, `now` is at or before `ends_at`, and `subtotal` meets
/// `threshold`. Otherwise returns `subtotal * discount_percent / 100`
/// rounded half away from zero to 2dp (pinned: the storefront estimate must
/// use the identical rule so displayed and charged totals agree).
#[must_use]
pub fn black_friday_discount(
    subtotal: Decimal,
    discount_percent: u32,
    threshold: Decimal,
    enabled: bool,
    now: DateTime<Utc>,
    ends_at: DateTime<Utc>,
) -> Decimal {
    if !enabled || discount_percent == 0 || now > ends_at || subtotal < threshold {
        return Decimal::ZERO;
    }
    (subtotal * Decimal::from(discount_percent) / Decimal::from(100))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Config-aware wrapper over [`black_friday_discount`].
///
/// Returns `Decimal::ZERO` unless `[promotions.black_friday]` is present,
/// enabled, and `ends_at` parses as RFC 3339 — an unparseable expiry fails
/// closed to no discount. `threshold_pence` converts exactly to major units.
#[must_use]
pub fn black_friday_discount_for_config(
    config: &BrandConfig,
    subtotal: Decimal,
    now: DateTime<Utc>,
) -> Decimal {
    let Some(bf) = config
        .promotions
        .as_ref()
        .and_then(|p| p.black_friday.as_ref())
    else {
        return Decimal::ZERO;
    };
    let Ok(ends_at) = bf.ends_at.parse::<DateTime<Utc>>() else {
        return Decimal::ZERO;
    };
    black_friday_discount(
        subtotal,
        bf.discount_percent,
        Decimal::from(bf.threshold_pence) / Decimal::from(100),
        bf.enabled,
        now,
        ends_at,
    )
}

/// One resolved Black Friday outcome for an order: the money discount, the
/// shipping waiver (tier perk), and the post-payment credit-back percentage
/// (honoured by the binary hook, never by order math).
#[derive(Debug, Clone, PartialEq)]
pub struct BlackFridayResolution {
    /// Discount off the qualifying subtotal, rounded half away from zero
    /// to 2dp — identical to the storefront estimate's rule.
    pub discount: Decimal,
    /// Waive the flat-table shipping fee (tier perk; vendor/dispatch zone
    /// fees are strategy economics and stay chargeable).
    pub free_shipping: bool,
    /// Post-payment store-credit percentage of the qualifying subtotal.
    pub credit_back_percent: u32,
    /// Storefront label of the winning tier (`None` on the legacy single
    /// threshold/percent path).
    pub tier_label: Option<String>,
}

/// Resolve the Black Friday offer for an order — tier ladder first, legacy
/// single threshold/percent as the fallback.
///
/// Returns `None` (no offer) unless the section is present, enabled, and
/// `now` is at or before `ends_at` (an unparseable expiry fails closed).
/// With `tiers` configured, the highest `min_subtotal_pence` at or below
/// the subtotal wins — bigger spend always lands on the better rung — and
/// a rung with `discount_percent == 0` still wins nothing (`None` keeps
/// typed promos alive). Without tiers, the legacy `threshold_pence` /
/// `discount_percent` pair decides, shipping waived.
#[must_use]
pub fn resolve_black_friday(
    config: &BrandConfig,
    subtotal: Decimal,
    now: DateTime<Utc>,
) -> Option<BlackFridayResolution> {
    let bf = config
        .promotions
        .as_ref()
        .and_then(|p| p.black_friday.as_ref())?;
    if !bf.enabled {
        return None;
    }
    let Ok(ends_at) = bf.ends_at.parse::<DateTime<Utc>>() else {
        return None;
    };
    if now > ends_at {
        return None;
    }
    let subtotal_pence = (subtotal * Decimal::from(100)).round_dp_with_strategy(
        0,
        RoundingStrategy::MidpointAwayFromZero,
    );

    // Progressive ladder: the highest qualifying rung wins.
    let winning = bf
        .tiers
        .iter()
        .filter(|t| Decimal::from(t.min_subtotal_pence) <= subtotal_pence)
        .max_by_key(|t| t.min_subtotal_pence);
    if let Some(tier) = winning {
        if tier.discount_percent == 0 && !tier.free_shipping && tier.credit_back_percent == 0 {
            return None;
        }
        return Some(BlackFridayResolution {
            discount: percent_off(subtotal, tier.discount_percent),
            free_shipping: tier.free_shipping,
            credit_back_percent: tier.credit_back_percent,
            tier_label: tier.label.clone(),
        });
    }

    // Legacy single threshold/percent path (no ladder configured).
    if bf.tiers.is_empty() && bf.discount_percent > 0 {
        let threshold = Decimal::from(bf.threshold_pence) / Decimal::from(100);
        if subtotal >= threshold {
            return Some(BlackFridayResolution {
                discount: percent_off(subtotal, bf.discount_percent),
                free_shipping: false,
                credit_back_percent: 0,
                tier_label: None,
            });
        }
    }
    None
}

/// `percent`% off `base`, rounded half away from zero to 2dp — the pinned
/// storefront-estimate parity rule. Zero for a zero `percent` or base.
#[must_use]
pub fn percent_off(base: Decimal, percent: u32) -> Decimal {
    if percent == 0 || base <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    (base * Decimal::from(percent) / Decimal::from(100))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Post-payment credit-back lookup: the credit-back percentage of the
/// highest tier whose `min_subtotal_pence` is at or below `subtotal`.
///
/// Window/enablement are deliberately ignored — an order that earned a
/// rung at order time keeps its perk even if payment confirms after the
/// offer expires (no clawback). Legacy single-rule configs carry no tiers
/// and resolve to 0; the caller skips the grant on 0.
#[must_use]
pub fn credit_back_percent_for_spend(config: &BrandConfig, subtotal: Decimal) -> u32 {
    let Some(bf) = config
        .promotions
        .as_ref()
        .and_then(|p| p.black_friday.as_ref())
    else {
        return 0;
    };
    let subtotal_pence = (subtotal * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    bf.tiers
        .iter()
        .filter(|t| {
            Decimal::from(t.min_subtotal_pence) <= subtotal_pence && t.credit_back_percent > 0
        })
        .max_by_key(|t| t.min_subtotal_pence)
        .map_or(0, |t| t.credit_back_percent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// Exact 2dp literal without the `dec!` macro (keeps dev-deps unchanged).
    fn gbp(pence: i64) -> Decimal {
        Decimal::new(pence, 2)
    }

    fn ends_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 29, 23, 59, 59).unwrap()
    }

    #[test]
    fn fifty_percent_off_qualifying_basket() {
        let now = Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap();
        assert_eq!(
            black_friday_discount(gbp(12600), 50, gbp(10000), true, now, ends_at()),
            gbp(6300)
        );
    }

    #[test]
    fn threshold_is_inclusive_to_the_penny() {
        let now = Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap();
        assert_eq!(
            black_friday_discount(gbp(10000), 50, gbp(10000), true, now, ends_at()),
            gbp(5000)
        );
        assert_eq!(
            black_friday_discount(gbp(9999), 50, gbp(10000), true, now, ends_at()),
            Decimal::ZERO
        );
    }

    #[test]
    fn expiry_boundary_is_inclusive() {
        let at_close = ends_at();
        let after_close = ends_at() + chrono::Duration::seconds(1);
        assert_eq!(
            black_friday_discount(gbp(20000), 50, gbp(10000), true, at_close, ends_at()),
            gbp(10000)
        );
        assert_eq!(
            black_friday_discount(gbp(20000), 50, gbp(10000), true, after_close, ends_at()),
            Decimal::ZERO
        );
    }

    #[test]
    fn disabled_or_zero_percent_pays_nothing() {
        let now = Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap();
        assert_eq!(
            black_friday_discount(gbp(50000), 50, gbp(10000), false, now, ends_at()),
            Decimal::ZERO
        );
        assert_eq!(
            black_friday_discount(gbp(50000), 0, gbp(10000), true, now, ends_at()),
            Decimal::ZERO
        );
    }

    #[test]
    fn rounding_is_half_away_from_zero() {
        // 100.01 * 50% = 50.005 -> 50.01, never banker's 50.00.
        let now = Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0).unwrap();
        assert_eq!(
            black_friday_discount(gbp(10001), 50, gbp(10000), true, now, ends_at()),
            gbp(5001)
        );
    }

    // ── resolve_black_friday: the progressive ladder ────────────────

    use crate::brand_config::{BlackFridayConfig, BlackFridayTier, PromotionsConfig};

    fn tier(min_pence: u64, percent: u32, free_shipping: bool, credit: u32) -> BlackFridayTier {
        BlackFridayTier {
            min_subtotal_pence: min_pence,
            discount_percent: percent,
            free_shipping,
            credit_back_percent: credit,
            label: None,
        }
    }

    fn tiered_config(tiers: Vec<BlackFridayTier>) -> BrandConfig {
        BrandConfig {
            promotions: Some(PromotionsConfig {
                black_friday: Some(BlackFridayConfig {
                    id: "bf-tiers".into(),
                    enabled: true,
                    threshold_pence: 0,
                    discount_percent: 0,
                    ends_at: ends_at().to_rfc3339(),
                    tiers,
                }),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn ladder_picks_the_highest_qualifying_rung() {
        let config = tiered_config(vec![
            tier(10_000, 50, false, 0),
            tier(25_000, 55, true, 5),
            tier(50_000, 60, true, 10),
        ]);
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        // £249.99 lands on rung 1: 50%, no shipping waiver.
        let r = resolve_black_friday(&config, gbp(24_999), now).expect("qualifies");
        assert_eq!(r.discount, gbp(12_500));
        assert!(!r.free_shipping);
        assert_eq!(r.credit_back_percent, 0);
        // £250.00 lands on rung 2: 55%, free shipping, 5% credit back.
        let r = resolve_black_friday(&config, gbp(25_000), now).expect("qualifies");
        assert_eq!(r.discount, gbp(13_750));
        assert!(r.free_shipping);
        assert_eq!(r.credit_back_percent, 5);
        // £500.00 lands on rung 3: 60%, 10% credit back.
        let r = resolve_black_friday(&config, gbp(50_000), now).expect("qualifies");
        assert_eq!(r.discount, gbp(30_000));
        assert_eq!(r.credit_back_percent, 10);
    }

    #[test]
    fn below_the_lowest_rung_is_no_offer() {
        let config = tiered_config(vec![tier(10_000, 50, false, 0)]);
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        // £99.99 misses the lowest rung by a penny — and must NOT fall
        // through to the legacy path (tiers is non-empty).
        assert_eq!(resolve_black_friday(&config, gbp(9_999), now), None);
    }

    #[test]
    fn expired_ladder_fails_closed() {
        let config = tiered_config(vec![tier(10_000, 50, false, 0)]);
        let after = Utc.with_ymd_and_hms(2026, 11, 30, 0, 0, 1).unwrap();
        assert_eq!(resolve_black_friday(&config, gbp(50_000), after), None);
        let mut bad = tiered_config(vec![tier(10_000, 50, false, 0)]);
        if let Some(p) = bad.promotions.as_mut() {
            if let Some(bf) = p.black_friday.as_mut() {
                bf.ends_at = "not-a-timestamp".into();
            }
        }
        assert_eq!(resolve_black_friday(&bad, gbp(50_000), after), None);
    }

    #[test]
    fn tier_label_survives_to_the_resolution() {
        let mut gold = tier(50_000, 60, true, 10);
        gold.label = Some("Gold".into());
        let config = tiered_config(vec![tier(10_000, 50, false, 0), gold]);
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        let r = resolve_black_friday(&config, gbp(80_000), now).expect("qualifies");
        assert_eq!(r.tier_label.as_deref(), Some("Gold"));
    }

    #[test]
    fn legacy_single_rule_still_works_without_tiers() {
        let config = BrandConfig {
            promotions: Some(PromotionsConfig {
                black_friday: Some(BlackFridayConfig {
                    id: "bf-legacy".into(),
                    enabled: true,
                    threshold_pence: 10_000,
                    discount_percent: 50,
                    ends_at: ends_at().to_rfc3339(),
                    tiers: Vec::new(),
                }),
            }),
            ..Default::default()
        };
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 9, 0, 0).unwrap();
        let r = resolve_black_friday(&config, gbp(12_600), now).expect("qualifies");
        assert_eq!(r.discount, gbp(6_300));
        assert!(!r.free_shipping);
        assert_eq!(r.credit_back_percent, 0);
        assert_eq!(r.tier_label, None);
        assert_eq!(resolve_black_friday(&config, gbp(9_999), now), None);
    }

    #[test]
    fn credit_back_uses_the_spend_rung_ignoring_the_window() {
        // The lookup deliberately ignores `enabled`/`ends_at`: credit was
        // EARNED at order time — expiry never claws it back.
        let config = tiered_config(vec![
            tier(10_000, 50, false, 0),
            tier(25_000, 55, true, 5),
            tier(50_000, 60, true, 10),
        ]);
        // £500 spend → Gold rung → 10%.
        assert_eq!(credit_back_percent_for_spend(&config, gbp(50_000)), 10);
        // £300 spend → Silver rung → 5%.
        assert_eq!(credit_back_percent_for_spend(&config, gbp(30_000)), 5);
        // £99.99 → no rung → 0.
        assert_eq!(credit_back_percent_for_spend(&config, gbp(9_999)), 0);
        // Legacy (no tiers) → 0; the grant path skips it.
        assert_eq!(
            credit_back_percent_for_spend(
                &BrandConfig::default(),
                gbp(50_000)
            ),
            0
        );
    }
}
