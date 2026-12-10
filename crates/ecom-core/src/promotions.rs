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
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The source layer a resolved promotion came from (storefront + receipt
/// attribution).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromotionSource {
    /// An active holiday from the calendar (carries the holiday id).
    Holiday(String),
    /// The always-on standing ladder.
    Standing,
    /// The legacy `black_friday` single rule.
    LegacyBlackFriday,
}

/// A resolved automatic promotion: the money discount, shipping waiver,
/// credit-back percentage, and attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionResolution {
    /// Discount off the qualifying subtotal, rounded half away from zero
    /// to 2dp — identical to the storefront estimate's rule.
    pub discount: Decimal,
    /// Waive the flat-table shipping fee (tier perk; vendor/dispatch zone
    /// fees are strategy economics and stay chargeable).
    pub free_shipping: bool,
    /// Post-payment store-credit percentage of the qualifying subtotal.
    pub credit_back_percent: u32,
    /// Storefront label of the winning tier.
    pub tier_label: Option<String>,
    /// Which layer won.
    pub source: PromotionSource,
    /// The next rung above the current subtotal, for "spend X more"
    /// nudges; `None` at the top rung or when nothing further grants.
    pub next_tier: Option<NextTier>,
}

/// The rung above the current subtotal within the winning layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextTier {
    /// Storefront label of the rung (e.g. `"Gold"`).
    pub label: Option<String>,
    /// The rung's qualifying subtotal, in minor units.
    pub min_subtotal_pence: u64,
    /// Percentage off at the rung.
    pub discount_percent: u32,
    /// How much more the basket needs, in minor units.
    pub remaining_pence: u64,
}

/// Qualifying subtotal in minor units, the same rounding the tier match uses.
fn subtotal_pence(subtotal: Decimal) -> u64 {
    let pence = (subtotal * Decimal::from(100))
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    u64::try_from(pence.mantissa()).unwrap_or(0)
}

/// The cheapest rung strictly above `subtotal_pence` that actually grants
/// something (a zero-grant rung is not a nudge).
fn next_tier_in(tiers: &[crate::brand_config::BlackFridayTier], subtotal: Decimal) -> Option<NextTier> {
    let current = subtotal_pence(subtotal);
    tiers
        .iter()
        .filter(|t| t.min_subtotal_pence > current)
        .filter(|t| t.discount_percent > 0 || t.free_shipping || t.credit_back_percent > 0)
        .min_by_key(|t| t.min_subtotal_pence)
        .map(|t| NextTier {
            label: t.label.clone(),
            min_subtotal_pence: t.min_subtotal_pence,
            discount_percent: t.discount_percent,
            remaining_pence: t.min_subtotal_pence - current,
        })
}

/// Concrete UTC window for a holiday in the given year.
///
/// `(starts_at, ends_at inclusive-second)`: one-off overrides parse
/// directly; recurring rules anchor on the rule's date and open
/// `window_days_before` days early for `duration_days`.
#[must_use]
pub fn holiday_window(
    holiday: &crate::brand_config::HolidayPromotion,
    year: i32,
) -> Option<(chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>)> {
    use chrono::{Datelike, Duration, TimeZone, Utc};

    if let (Some(s), Some(e)) = (&holiday.starts_at, &holiday.ends_at) {
        let start = s.parse::<chrono::DateTime<chrono::Utc>>().ok()?;
        let end = e.parse::<chrono::DateTime<chrono::Utc>>().ok()?;
        return Some((start, end));
    }
    let recurrence = holiday.recurrence.as_ref()?;
    let use_tz = |y: i32, m: u32, d: u32| Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).single();
    let anchor = match recurrence {
        crate::brand_config::Recurrence::Fixed { month, day } => use_tz(year, *month, *day)?,
        crate::brand_config::Recurrence::NthWeekday {
            month,
            week,
            weekday,
        } => {
            if *weekday == 0 || *weekday > 7 || *week == 0 || *week > 5 {
                return None;
            }
            // chrono Weekday: Mon=0 .. Sun=6 (num_days_from_monday numbering).
            let target_num = *weekday - 1;
            let target = match target_num {
                0 => chrono::Weekday::Mon,
                1 => chrono::Weekday::Tue,
                2 => chrono::Weekday::Wed,
                3 => chrono::Weekday::Thu,
                4 => chrono::Weekday::Fri,
                5 => chrono::Weekday::Sat,
                _ => chrono::Weekday::Sun,
            };
            // First `weekday` of the month, then step forward (week-1)
            // occurrences; week 5 clamps to the last occurrence in month.
            let first = use_tz(year, *month, 1)?;
            let first_wd = first.weekday().num_days_from_monday();
            let offset = (target.num_days_from_monday() + 7 - first_wd) % 7
                + (*week - 1) * 7;
            let candidate = first + Duration::days(i64::from(offset));
            if candidate.month() == *month {
                candidate
            } else {
                // The requested week-th occurrence spills out of the month:
                // clamp to the month's last matching weekday.
                let last = use_tz(year, *month, 1)? + Duration::days(31);
                let last = last - Duration::days(i64::from(last.day() - 1));
                let back = (last.weekday().num_days_from_monday() + 7
                    - target.num_days_from_monday())
                    % 7;
                last - Duration::days(i64::from(back))
            }
        }
    };
    let start =
        anchor - Duration::days(i64::from(holiday.window_days_before));
    let end = anchor + Duration::days(i64::from(holiday.duration_days.saturating_sub(1)))
        + Duration::hours(23)
        + Duration::minutes(59)
        + Duration::seconds(59);
    Some((start, end))
}

fn tiers_resolution(
    tiers: &[crate::brand_config::BlackFridayTier],
    subtotal: Decimal,
    source: PromotionSource,
) -> Option<PromotionResolution> {
    let current_pence = subtotal_pence(subtotal);
    let winning = tiers
        .iter()
        .filter(|t| t.min_subtotal_pence <= current_pence)
        .max_by_key(|t| t.min_subtotal_pence)?;
    if winning.discount_percent == 0
        && !winning.free_shipping
        && winning.credit_back_percent == 0
    {
        return None;
    }
    Some(PromotionResolution {
        discount: percent_off(subtotal, winning.discount_percent),
        free_shipping: winning.free_shipping,
        credit_back_percent: winning.credit_back_percent,
        tier_label: winning.label.clone(),
        source,
        next_tier: next_tier_in(tiers, subtotal),
    })
}

/// Resolve the ACTIVE automatic promotion for an order.
///
/// Priority: holiday calendar (highest priority, latest start among
/// overlaps), then the standing ladder, then the legacy `black_friday`
/// rule. Recurring holidays are evaluated for `now`'s year and the prior
/// year (a Jan 1 order still sees a Dec 31-anchored window).
#[must_use]
pub fn resolve_active_promotion(
    config: &BrandConfig,
    subtotal: Decimal,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<PromotionResolution> {
    use chrono::Datelike;
    let promotions = config.promotions.as_ref()?;

    // 1. Holiday calendar (overrides the standing ladder for its window).
    let mut holidays: Vec<_> = promotions
        .holidays
        .iter()
        .filter(|h| h.enabled)
        .collect();
    holidays.sort_by_key(|h| std::cmp::Reverse(h.priority));
    for holiday in holidays {
        for year in [now.year(), now.year() - 1] {
            if let Some((start, end)) = holiday_window(holiday, year) {
                if now < start || now > end {
                    continue;
                }
                if let Some(r) = tiers_resolution(
                    &holiday.tiers,
                    subtotal,
                    PromotionSource::Holiday(holiday.id.clone()),
                ) {
                    return Some(r);
                }
            }
        }
    }

    // 2. Standing ladder.
    if let Some(r) = promotions
        .standing
        .as_ref()
        .filter(|s| s.enabled)
        .and_then(|s| tiers_resolution(&s.tiers, subtotal, PromotionSource::Standing))
    {
        return Some(r);
    }

    // 3. Legacy black_friday single rule.
    resolve_black_friday(config, subtotal, now).map(|r| PromotionResolution {
        discount: r.discount,
        free_shipping: r.free_shipping,
        credit_back_percent: r.credit_back_percent,
        tier_label: r.tier_label,
        source: PromotionSource::LegacyBlackFriday,
        next_tier: None,
    })
}

/// The next standing-ladder rung for cart nudges, independent of whether a
/// rung currently wins.
///
/// Covers the "spend £30 more for 10% off" case below the first rung.
/// `None` while a holiday window is live (the holiday promotion's own
/// `next_tier` owns that display), when the ladder is off, or at the top
/// rung.
#[must_use]
pub fn ladder_next_tier(
    config: &BrandConfig,
    subtotal: Decimal,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<NextTier> {
    use chrono::Datelike;
    let promotions = config.promotions.as_ref()?;
    // Mirror resolve_active_promotion's priority: a live holiday window wins.
    let holiday_active = promotions
        .holidays
        .iter()
        .filter(|h| h.enabled)
        .any(|h| {
            [now.year(), now.year() - 1].iter().any(|&year| {
                holiday_window(h, year).is_some_and(|(start, end)| now >= start && now <= end)
            })
        });
    if holiday_active {
        return None;
    }
    let ladder = promotions.standing.as_ref().filter(|s| s.enabled)?;
    next_tier_in(&ladder.tiers, subtotal)
}

/// Combine an automatic discount with a typed promo code MULTIPLICATIVELY.
///
/// The owner's 2026-11-28 decision: codes apply on top of the automatic
/// layer — a 50% auto + 10% code yields 55% total, never 60% additive,
/// and the result can never exceed the subtotal.
#[must_use]
pub fn combine_auto_with_code(
    subtotal: Decimal,
    auto_discount: Decimal,
    code_discount: Decimal,
) -> Decimal {
    if subtotal <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    if auto_discount <= Decimal::ZERO {
        return code_discount.min(subtotal);
    }
    if code_discount <= Decimal::ZERO {
        return auto_discount.min(subtotal);
    }
    let auto_rate = Decimal::ONE - (auto_discount / subtotal).min(Decimal::ONE);
    let code_rate = Decimal::ONE - (code_discount / subtotal).min(Decimal::ONE);
    (subtotal * (Decimal::ONE - auto_rate * code_rate))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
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
                standing: None,
                holidays: Vec::new(),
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
                standing: None,
                holidays: Vec::new(),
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

    // ── resolve_active_promotion: holiday calendar + standing ladder ──

    use crate::brand_config::{HolidayPromotion, PromotionsConfig as P2, Recurrence, StandingLadder};

    fn holiday(id: &str, priority: u32, recurrence: Option<Recurrence>, tiers: Vec<BlackFridayTier>) -> HolidayPromotion {
        HolidayPromotion {
            id: id.into(),
            name: id.into(),
            enabled: true,
            priority,
            recurrence,
            starts_at: None,
            ends_at: None,
            window_days_before: 0,
            duration_days: 1,
            tiers,
        }
    }

    fn full_config(standing: Option<StandingLadder>, holidays: Vec<HolidayPromotion>) -> BrandConfig {
        BrandConfig {
            promotions: Some(P2 {
                black_friday: Some(BlackFridayConfig {
                    id: "bf-legacy".into(),
                    enabled: true,
                    threshold_pence: 10_000,
                    discount_percent: 50,
                    ends_at: "2099-01-01T00:00:00Z".into(),
                    tiers: Vec::new(),
                }),
                standing,
                holidays,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn fixed_recurrence_window_activates_on_the_day() {
        let h = holiday("halloween", 10, Some(Recurrence::Fixed { month: 10, day: 31 }), vec![tier(10_000, 30, true, 0)]);
        let config = full_config(None, vec![h]);
        let on = Utc.with_ymd_and_hms(2027, 10, 31, 12, 0, 0).unwrap();
        let r = resolve_active_promotion(&config, gbp(20_000), on).expect("halloween active");
        assert_eq!(r.discount, gbp(6_000));
        assert!(matches!(r.source, PromotionSource::Holiday(id) if id == "halloween"));
        // The day after: falls through to the legacy rule.
        let off = Utc.with_ymd_and_hms(2027, 11, 1, 12, 0, 0).unwrap();
        let r = resolve_active_promotion(&config, gbp(20_000), off).expect("legacy active");
        assert!(matches!(r.source, PromotionSource::LegacyBlackFriday));
    }

    #[test]
    fn nth_weekday_recurrence_computes_us_thanksgiving_2026() {
        // 4th Thursday of November 2026 = Nov 26.
        let h = holiday(
            "thanksgiving",
            5,
            Some(Recurrence::NthWeekday { month: 11, week: 4, weekday: 4 }),
            vec![tier(10_000, 40, false, 0)],
        );
        let config = full_config(None, vec![h]);
        let on = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        let r = resolve_active_promotion(&config, gbp(20_000), on).expect("thanksgiving active");
        assert_eq!(r.discount, gbp(8_000));
    }

    #[test]
    fn holiday_overrides_standing_and_higher_priority_wins_overlaps() {
        let standing = StandingLadder {
            enabled: true,
            tiers: vec![tier(10_000, 10, false, 0)],
            label: Some("Member savings".into()),
        };
        let halloween = holiday("halloween", 10, Some(Recurrence::Fixed { month: 10, day: 31 }), vec![tier(10_000, 30, true, 0)]);
        let mut bf = holiday("black-friday", 50, None, vec![tier(10_000, 50, true, 5)]);
        bf.starts_at = Some("2026-11-27T00:00:00Z".into());
        bf.ends_at = Some("2026-11-30T23:59:59Z".into());
        let config = full_config(Some(standing), vec![halloween, bf]);

        // Normal time: the standing ladder wins.
        let calm = Utc.with_ymd_and_hms(2027, 3, 15, 12, 0, 0).unwrap();
        let r = resolve_active_promotion(&config, gbp(20_000), calm).expect("standing active");
        assert!(matches!(r.source, PromotionSource::Standing));
        assert_eq!(r.discount, gbp(2_000));

        // Halloween: overrides standing.
        let r = resolve_active_promotion(&config, gbp(20_000), Utc.with_ymd_and_hms(2027, 10, 31, 12, 0, 0).unwrap()).expect("halloween");
        assert!(matches!(r.source, PromotionSource::Holiday(id) if id == "halloween"));

        // BF weekend: highest priority wins the overlap (BF priority 50).
        let bf_day = Utc.with_ymd_and_hms(2026, 11, 28, 12, 0, 0).unwrap();
        let r = resolve_active_promotion(&config, gbp(20_000), bf_day).expect("bf active");
        assert!(matches!(r.source, PromotionSource::Holiday(id) if id == "black-friday"));
        assert_eq!(r.discount, gbp(10_000));
        assert!(r.free_shipping);
    }

    #[test]
    fn codes_stack_multiplicatively_on_the_auto_layer() {
        // 50% auto + 10% code: 1 - 0.5×0.9 = 55% total.
        assert_eq!(
            combine_auto_with_code(gbp(20_000), gbp(10_000), gbp(2_000)),
            gbp(11_000)
        );
        // 55% auto + 10% code: 1 - 0.45×0.9 = 59.5% total.
        assert_eq!(
            combine_auto_with_code(gbp(20_000), gbp(11_000), gbp(2_000)),
            gbp(11_900)
        );
        // Only a code: passes through.
        assert_eq!(combine_auto_with_code(gbp(20_000), Decimal::ZERO, gbp(2_000)), gbp(2_000));
        // Only auto: passes through.
        assert_eq!(combine_auto_with_code(gbp(20_000), gbp(10_000), Decimal::ZERO), gbp(10_000));
        // Multiplicative never reaches 100%: 95% auto × 95% code = 99.75% off.
        assert_eq!(
            combine_auto_with_code(gbp(20_000), gbp(19_000), gbp(19_000)),
            gbp(19_950)
        );
    }
}

#[cfg(test)]
mod next_tier_tests {
    use super::*;
    use crate::brand_config::{BlackFridayTier, BrandConfig};
    use chrono::TimeZone;

    fn rung(pence: u64, pct: u32, label: &str) -> BlackFridayTier {
        BlackFridayTier {
            min_subtotal_pence: pence,
            discount_percent: pct,
            free_shipping: false,
            credit_back_percent: 0,
            label: Some(label.to_string()),
        }
    }

    fn config() -> BrandConfig {
        use crate::brand_config::{PromotionsConfig, StandingLadder};
        let mut c = BrandConfig::default();
        let mut p = PromotionsConfig::default();
        p.standing = Some(StandingLadder {
            enabled: true,
            label: Some("Member savings".to_string()),
            tiers: vec![
                rung(15000, 10, "Bronze"),
                rung(30000, 15, "Silver"),
                rung(60000, 20, "Gold"),
            ],
        });
        c.promotions = Some(p);
        c
    }

    fn now() -> chrono::DateTime<chrono::Utc> {
        // Mid-year: no holiday window can be live.
        chrono::Utc.with_ymd_and_hms(2027, 6, 15, 12, 0, 0).unwrap()
    }

    #[test]
    fn resolution_carries_the_next_rung() {
        let r = resolve_active_promotion(&config(), Decimal::new(20000, 2), now()).expect("Bronze wins");
        let next = r.next_tier.expect("a rung above");
        assert_eq!(next.label.as_deref(), Some("Silver"));
        assert_eq!(next.min_subtotal_pence, 30000);
        assert_eq!(next.remaining_pence, 10000);
    }

    #[test]
    fn the_holiday_layer_owns_the_next_tier_inside_its_window() {
        use crate::brand_config::HolidayPromotion;
        // A holiday window live at now() (2027-06-15) with its own rungs,
        // sitting above a standing ladder with different rungs.
        let mut c = config();
        let holiday = HolidayPromotion {
            id: "test-season".into(),
            name: "Test season".into(),
            enabled: true,
            priority: 10,
            recurrence: None,
            starts_at: Some("2027-06-10T00:00:00Z".into()),
            ends_at: Some("2027-06-20T23:59:59Z".into()),
            window_days_before: 0,
            duration_days: 0,
            tiers: vec![rung(10000, 25, "Season-A"), rung(20000, 35, "Season-B")],
        };
        c.promotions.as_mut().unwrap().holidays.push(holiday);

        let r = resolve_active_promotion(&c, Decimal::new(12000, 2), now()).expect("holiday wins");
        assert_eq!(r.tier_label.as_deref(), Some("Season-A"), "the holiday layer, not the ladder");
        let next = r.next_tier.expect("its next rung");
        assert_eq!(next.label.as_deref(), Some("Season-B"));
        assert_eq!(next.remaining_pence, 8000);

        // Outside the window the ladder takes over with ITS rungs.
        let outside = chrono::Utc.with_ymd_and_hms(2027, 7, 1, 12, 0, 0).unwrap();
        let r2 = resolve_active_promotion(&c, Decimal::new(16000, 2), outside).expect("ladder");
        assert_eq!(r2.tier_label.as_deref(), Some("Bronze"));
        assert_eq!(
            r2.next_tier.and_then(|n| n.label).as_deref(),
            Some("Silver"),
            "the ladder's own next rung"
        );
    }

    #[test]
    fn top_rung_has_no_next() {
        let r = resolve_active_promotion(&config(), Decimal::new(70000, 2), now()).expect("Gold wins");
        assert!(r.next_tier.is_none());
    }

    #[test]
    fn below_the_first_rung_the_ladder_preview_still_nudges() {
        // No winning tier at £100 -- but the preview names the first rung.
        assert!(resolve_active_promotion(&config(), Decimal::new(10000, 2), now()).is_none());
        let next = ladder_next_tier(&config(), Decimal::new(10000, 2), now()).expect("preview");
        assert_eq!(next.label.as_deref(), Some("Bronze"));
        assert_eq!(next.remaining_pence, 5000);
    }

    #[test]
    fn tier_boundaries_are_exact() {
        // One penny under the rung: no promotion at all.
        assert!(resolve_active_promotion(&config(), Decimal::new(14999, 2), now()).is_none());
        // Exactly at the rung: Bronze wins with its full percentage.
        let r = resolve_active_promotion(&config(), Decimal::new(15000, 2), now()).expect("Bronze at threshold");
        assert_eq!(r.discount, Decimal::new(1500, 2));
        assert_eq!(r.tier_label.as_deref(), Some("Bronze"));
        // The boundary belongs to the higher rung.
        let r = resolve_active_promotion(&config(), Decimal::new(30000, 2), now()).expect("Silver");
        assert_eq!(r.discount, Decimal::new(4500, 2));
        // Rounding: 10% of 155.55 = 15.555 -> 15.56 (midpoint away from zero).
        let r = resolve_active_promotion(&config(), Decimal::new(15555, 2), now()).expect("Bronze");
        assert_eq!(r.discount, Decimal::new(1556, 2));
    }
}

#[cfg(test)]
mod promotion_properties {
    use super::*;
    use crate::brand_config::{BlackFridayTier, BrandConfig, PromotionsConfig, StandingLadder};
    use chrono::TimeZone;
    use proptest::prelude::*;

    fn tier(min: u64, pct: u32) -> BlackFridayTier {
        BlackFridayTier {
            min_subtotal_pence: min,
            discount_percent: pct,
            free_shipping: false,
            credit_back_percent: 0,
            label: Some(format!("T{min}")),
        }
    }

    fn config_with(tiers: Vec<BlackFridayTier>) -> BrandConfig {
        let mut c = BrandConfig::default();
        let mut p = PromotionsConfig::default();
        p.standing = Some(StandingLadder { enabled: true, label: Some("ladder".into()), tiers });
        c.promotions = Some(p);
        c
    }

    fn now() -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.with_ymd_and_hms(2027, 6, 15, 12, 0, 0).unwrap()
    }

    fn ladder(mins: &[u64], pcts: &[u32]) -> BrandConfig {
        config_with(mins.iter().zip(pcts).map(|(m, p)| tier(*m, *p)).collect())
    }

    /// A well-formed ladder: rungs sorted by subtotal with non-decreasing
    /// percentages - the shape brand.toml is documented to hold
    /// ("bigger spend always lands on the better rung").
    fn monotone_ladder(mins: &[u64], pcts: &[u32]) -> BrandConfig {
        let mut rungs: Vec<(u64, u32)> = mins.iter().copied().zip(pcts.iter().copied()).collect();
        rungs.sort_unstable();
        let mut best = 0u32;
        let tiers = rungs
            .into_iter()
            .map(|(m, p)| { best = best.max(p); tier(m, best) })
            .collect();
        config_with(tiers)
    }

    #[test]
    fn the_cash_discount_can_fall_when_a_higher_rung_trades_it_for_shipping() {
        // "Better rung" is not "bigger cash discount": a higher rung may
        // trade percentage for free shipping (or credit-back), so the cash
        // discount is NOT monotone in spend even on a well-formed ladder.
        // This documents the semantics so the product question (is a
        // 0%+free-shipping rung "better" than 20%?) is visible, not silent.
        let mut shipping_rung = tier(27_500, 0);
        shipping_rung.free_shipping = true;
        let cfg = config_with(vec![tier(0, 20), shipping_rung]);
        let low = resolve_active_promotion(&cfg, Decimal::new(100, 2), now()).unwrap();
        let high = resolve_active_promotion(&cfg, Decimal::new(27_551, 2), now()).unwrap();
        assert_eq!(low.discount, Decimal::new(20, 2), "£1.00 at 20%");
        assert_eq!(high.discount, Decimal::ZERO, "the higher rung grants no cash");
        assert!(high.free_shipping, "but it grants free shipping");
    }

    proptest! {
        #[test]
        fn discount_never_exceeds_subtotal(
            mins in prop::collection::vec(0u64..100_000, 1..5),
            pcts in prop::collection::vec(0u32..60, 1..5),
            sub in 0i64..200_000i64,
        ) {
            let s = Decimal::new(sub, 2);
            if let Some(r) = resolve_active_promotion(&ladder(&mins, &pcts), s, now()) {
                prop_assert!(r.discount >= Decimal::ZERO);
                prop_assert!(r.discount <= s);
            }
        }

        #[test]
        fn discount_is_monotone_in_spend(
            mins in prop::collection::vec(0u64..100_000, 1..5),
            pcts in prop::collection::vec(0u32..60, 1..5),
            a in 0i64..200_000i64,
            b in 0i64..200_000i64,
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let cfg = monotone_ladder(&mins, &pcts);
            let d = |v: i64| resolve_active_promotion(&cfg, Decimal::new(v, 2), now()).map_or(Decimal::ZERO, |r| r.discount);
            prop_assert!(d(lo) <= d(hi), "bigger spend must never discount less");
        }

        #[test]
        fn resolution_is_deterministic(
            mins in prop::collection::vec(0u64..100_000, 1..5),
            pcts in prop::collection::vec(0u32..60, 1..5),
            sub in 0i64..200_000i64,
        ) {
            let cfg = ladder(&mins, &pcts);
            let s = Decimal::new(sub, 2);
            prop_assert_eq!(resolve_active_promotion(&cfg, s, now()), resolve_active_promotion(&cfg, s, now()));
        }

        #[test]
        fn stacking_stays_between_the_max_and_the_subtotal(
            sub in 0i64..200_000i64,
            auto in 0i64..100_000i64,
            code in 0i64..100_000i64,
        ) {
            let s = Decimal::new(sub, 2);
            let a = Decimal::new(auto, 2).min(s);
            let c = Decimal::new(code, 2).min(s);
            let combined = combine_auto_with_code(s, a, c);
            prop_assert!(combined <= s, "never above the subtotal");
            prop_assert!(combined >= a.max(c), "stacking never reduces the best single saving");
        }
    }
}
