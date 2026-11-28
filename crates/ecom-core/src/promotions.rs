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
}
