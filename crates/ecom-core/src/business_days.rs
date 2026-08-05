//! Business-day arithmetic for the shipping-insurance delay guarantee.
//!
//! The insurance guarantee ("refund or reship if your delivery is delayed")
//! is measured in **business days** (Mon–Fri, UTC) from **order placement**
//! (`orders.created_at`). This module provides the single source of truth
//! for that computation so the admin claims flow and (future) auto-flag
//! worker agree on when an order is late.
//!
//! v1 scope: no bank holidays are observed. Weekends (Sat/Sun) count zero.

use chrono::{DateTime, Datelike, Utc};

/// Full business days elapsed between `from` (order placement) and `now`.
///
/// ## Semantics
/// - Counts **Mon–Fri only** (UTC). Weekend days contribute 0.
/// - Day-based: counts the weekdays in `(from.date, now.date]` — the start
///   date is excluded, the end date is included once reached.
/// - If `now <= from` (same instant or earlier), returns `0`.
///
/// ## Examples
/// - Order placed Mon 09:00, checked Mon 23:00 → `0` (start day excluded).
/// - Order placed Mon 09:00, checked Tue 09:00 → `1`.
/// - Order placed Mon 09:00, checked next Mon 09:00 → `5`.
/// - Order placed Fri 09:00, checked Mon 09:00 → `1` (Mon is the first
///   business day counted after the weekend).
///
/// # Panics
/// Panics only if the internal day increment overflows the `NaiveDate`
/// range — unreachable in practice for real order timestamps.
#[must_use]
pub fn business_days_between(from: &DateTime<Utc>, now: &DateTime<Utc>) -> u32 {
    if now <= from {
        return 0;
    }
    let mut count = 0u32;
    let mut day = from.date_naive() + chrono::Days::new(1);
    let end = now.date_naive();
    while day <= end {
        if day.weekday().number_from_monday() <= 5 {
            count += 1;
        }
        day = day
            .checked_add_days(chrono::Days::new(1))
            .expect("day overflow");
    }
    count
}

/// `true` if the UTC date of `dt` is Mon–Fri.
#[must_use]
pub fn is_business_day(dt: &DateTime<Utc>) -> bool {
    dt.weekday().number_from_monday() <= 5
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn dt(y: i32, mo: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, min, 0)
            .single()
            .expect("valid date")
    }

    #[test]
    fn same_instant_is_zero() {
        let t = dt(2026, 8, 3, 9, 0); // Monday
        assert_eq!(business_days_between(&t, &t), 0);
    }

    #[test]
    fn now_before_from_is_zero() {
        let from = dt(2026, 8, 3, 9, 0); // Monday
        let now = dt(2026, 8, 3, 8, 0);
        assert_eq!(business_days_between(&from, &now), 0);
    }

    #[test]
    fn one_weekday_day_elapsed() {
        let from = dt(2026, 8, 3, 9, 0); // Mon
        let now = dt(2026, 8, 4, 9, 0); // Tue
        assert_eq!(business_days_between(&from, &now), 1);
    }

    #[test]
    fn partial_weekday_day_counts_zero() {
        let from = dt(2026, 8, 3, 9, 0); // Mon
        let now = dt(2026, 8, 3, 23, 0); // Mon evening — start day excluded
        assert_eq!(business_days_between(&from, &now), 0);
    }

    #[test]
    fn full_week_weekday_count() {
        // Mon 09:00 → next Mon 09:00 = 5 business days (Tue..Fri + Mon).
        let from = dt(2026, 8, 3, 9, 0); // Mon
        let now = dt(2026, 8, 10, 9, 0); // next Mon
        assert_eq!(business_days_between(&from, &now), 5);
    }

    #[test]
    fn weekend_contributes_nothing() {
        // Fri 09:00 → Mon 09:00 = 1 business day (Monday).
        let from = dt(2026, 8, 7, 9, 0); // Fri
        let now = dt(2026, 8, 10, 9, 0); // Mon
        assert_eq!(business_days_between(&from, &now), 1);
    }

    #[test]
    fn weekend_then_one_business_day() {
        // Fri 09:00 → Tue 09:00 = 2 business days (Mon, Tue).
        let from = dt(2026, 8, 7, 9, 0); // Fri
        let now = dt(2026, 8, 11, 9, 0); // Tue
        assert_eq!(business_days_between(&from, &now), 2);
    }

    #[test]
    fn uk_threshold_example() {
        // UK guarantee triggers at >8 business days. Order Mon 09:00,
        // checked the following Thu 09:00 = 8 business days → NOT delayed.
        let from = dt(2026, 8, 3, 9, 0); // Mon
        let now = dt(2026, 8, 13, 9, 0); // next Thu
        assert_eq!(business_days_between(&from, &now), 8);
        // Following Fri 09:00 = 9 business days → delayed.
        let now2 = dt(2026, 8, 14, 9, 0); // next Fri
        assert_eq!(business_days_between(&from, &now2), 9);
    }
}
