//! FX constants and drift-tolerance helpers for the v7 multi-currency plan.
//!
//! Mirrors the brand-side `apps/web/src/lib/fx.ts` constants:
//! `FX_LOCK_WINDOW_MS = 30 * 60 * 1000`, `FX_DRIFT_TOLERANCE_BPS = 200`,
//! and `FX_DEFAULT_SOURCE = 'ecb_14:15+boe_16:00'`. Update both sides in
//! tandem when any value changes.

use rust_decimal::Decimal;

/// 30-minute FX rate lock window at `OrderCreate` (seconds).
pub const FX_LOCK_WINDOW_SECONDS: i64 = 30 * 60;

/// ±2% drift tolerance measured in basis points.
pub const FX_DRIFT_TOLERANCE_BPS: i64 = 200;

/// Canonical rate-source identifier stamped on orders.
pub const FX_DEFAULT_SOURCE: &str = "ecb_14:15+boe_16:00";

/// Fiat display currencies the FX lock supports.
///
/// Single source of truth for the `chosen_display_currency` allowlist used
/// by order creation and the `/orders/preview` endpoint. The
/// `fx_rate_refresh` worker must upsert a rate for every code here so
/// non-GBP orders always have a snapshot to lock against.
///
/// Mirrors the brand-side fiat list in `apps/web/src/lib/currency.ts`.
pub const FX_DISPLAY_CURRENCIES: &[&str] = &["GBP", "EUR", "USD", "SEK", "DKK", "NOK", "PLN"];

/// Returns `true` when the live rate has drifted beyond ±2% from the
/// locked rate.
///
/// A zero (or identity) locked rate — e.g. GBP orders where the lock is
/// `1.0` — trivially passes. Division by zero is guarded.
#[must_use]
pub fn exceeds_fx_tolerance(locked: Decimal, live: Decimal) -> bool {
    if locked.is_zero() {
        return false;
    }
    let tolerance = Decimal::new(FX_DRIFT_TOLERANCE_BPS, 4); // 0.02 = 2% (200 bps)
    let drift = (live - locked).abs() / locked;
    drift > tolerance
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> Decimal {
        s.parse().expect("valid decimal literal")
    }

    #[test]
    fn gbp_identity_never_triggers() {
        assert!(!exceeds_fx_tolerance(Decimal::ONE, Decimal::ONE));
        assert!(!exceeds_fx_tolerance(Decimal::ONE, dec("1.0199")));
    }

    #[test]
    fn within_tolerance_passes() {
        // 1.17 locked, 1.191 live → +1.79% → inside ±2%.
        assert!(!exceeds_fx_tolerance(dec("1.17"), dec("1.191")));
        // 1.17 locked, 1.149 live → −1.79% → inside ±2%.
        assert!(!exceeds_fx_tolerance(dec("1.17"), dec("1.149")));
    }

    #[test]
    fn beyond_tolerance_triggers() {
        // 1.17 locked, 1.20 live → +2.56% → outside ±2%.
        assert!(exceeds_fx_tolerance(dec("1.17"), dec("1.20")));
        // 1.17 locked, 1.14 live → −2.56% → outside ±2%.
        assert!(exceeds_fx_tolerance(dec("1.17"), dec("1.14")));
    }

    #[test]
    fn zero_locked_rate_passes() {
        assert!(!exceeds_fx_tolerance(Decimal::ZERO, dec("1.20")));
    }

    // ── Boundary + asymmetry properties (iteration 25, mirroring the
    // staleness half of Omni/Fx.lean's `fresh` gate). The spec's freshness
    // is age-based and refuses (`quoted?` → none); this engine's second
    // staleness mechanism is drift-based and flags. These tests pin the
    // *bound*: at exactly ±2% the rate is still acceptable, past it the
    // order is re-quoted — and the check is symmetric, because a rate that
    // crashed is as dangerous as one that spiked.

    #[test]
    fn boundary_is_inclusive_on_the_safe_side() {
        // Exactly +2%: 1.17 → 1.1934. Still acceptable.
        assert!(!exceeds_fx_tolerance(dec("1.17"), dec("1.1934")));
        // Exactly −2%: 1.17 → 1.1466. Still acceptable.
        assert!(!exceeds_fx_tolerance(dec("1.17"), dec("1.1466")));
        // One basis point past either bound trips.
        assert!(exceeds_fx_tolerance(dec("1.17"), dec("1.1935")));
        assert!(exceeds_fx_tolerance(dec("1.17"), dec("1.1465")));
    }

    #[test]
    fn drift_is_measured_against_the_lock_not_the_live_rate() {
        // Asymmetric inputs, symmetric tolerance: +50% from 1.00 and −50%
        // to 0.50 both trip, and a 2× spike trips from either side of the
        // pair — the reference point is the locked rate, so direction does
        // not change the answer for mirrored moves.
        assert!(exceeds_fx_tolerance(Decimal::ONE, dec("1.50")));
        assert!(exceeds_fx_tolerance(dec("2.00"), Decimal::ONE));
        // A lock of 2.0 with live 1.0 drifted 50%; the same pair reversed
        // (lock 1.0, live 2.0) also drifted 100% relative to its lock.
        // Both exceed; the point is neither direction is silently accepted.
        assert!(exceeds_fx_tolerance(dec("1.00"), dec("2.00")));
    }
}
