//! The spec-to-code oracle mirror (`RESEARCH_LOOP` cycle 7, iteration 12).
//!
//! Every expected value in this file is a kernel-checked fact in
//! `ecom-engine-spec`'s `Omni/Money.lean` ("Oracle vectors" section).
//! The spec states what these functions evaluate to; this file asserts
//! the engine produces exactly that. Change a vector on either side and
//! a gate goes red — the two representations cannot drift silently.
//!
//! Vectors 4 and 5 pin the two DOCUMENTED divergences (integer
//! truncation vs exact Decimal; total `toMinor` vs fail-closed
//! `to_pence`) rather than hiding them.

use ecom_core::money::{Amounted, Gbp, Money, Usd};
use rust_decimal::Decimal;

fn d(num: i64, scale: u32) -> Decimal {
    Decimal::new(num, scale)
}

/// Vector 1 — same-scale addition: £4.99 + £2.50 = £7.49.
#[test]
fn oracle_add_same_scale() {
    let a = Money::from_pence(499);
    let b = Money::from_pence(250);
    let sum = a.checked_add(b).expect("same-scale add is exact");
    assert_eq!(sum.as_decimal(), d(749, 2));
    assert_eq!(sum.to_pence(), Some(749));
}

/// Vector 2 — cross-scale addition aligns UP, never down: £1.250 +
/// £2.50 = £3.750, value-exact at the coarser scale.
#[test]
fn oracle_add_cross_scale_aligns_up() {
    let a = Amounted::<Gbp>::from_decimal(d(1250, 3));
    let b = Amounted::<Gbp>::from_decimal(d(250, 2));
    let sum = a.checked_add(b).expect("rescale-up add is exact");
    assert_eq!(sum.as_decimal(), d(3750, 3));
}

/// Vector 3 — exact conversion: £100.00 → $117.00 at 117/100.
#[test]
fn oracle_convert_exact() {
    let gbp = Money::from_pence(10_000);
    let usd = gbp.convert::<Usd>(d(117, 2)).expect("positive rate");
    assert_eq!(usd.as_decimal(), d(11_700, 2));
}

/// Vector 4 — the DOCUMENTED divergence: a non-divisible conversion.
/// The engine's Decimal product is exact ($117.0117); the spec's
/// integer-rate model truncates to 11701 (pinned in `Omni/Money.lean`).
/// This is why the engine's payment path locks one high-precision quote
/// instead of compounding integer rates.
#[test]
fn oracle_convert_inexact_documents_divergence() {
    let gbp = Money::from_pence(10_001);
    let usd = gbp.convert::<Usd>(d(117, 2)).expect("positive rate");
    assert_eq!(usd.as_decimal(), d(1_170_117, 4));
}

/// Vector 5 — the second DOCUMENTED divergence (the iteration-27
/// fail-closed fix): £4.995 is not whole pence, so `to_pence` refuses
/// instead of truncating; the spec's `toMinor` is total.
#[test]
fn oracle_fractional_penny_refused() {
    let money = Amounted::<Gbp>::from_decimal(d(4995, 3));
    assert_eq!(money.to_pence(), None);
}

/// Vectors 4'/6 — the rate-lock model (cycle 8 iteration 3): the
/// spec's `convertRounded` quantizes the exact product half-up at the
/// target scale, which is exactly the engine's stablecoin path
/// (`round_dp_with_strategy(2, MidpointAwayFromZero)`). Vector 4's
/// divergence is closed by the model, not by the engine.
#[test]
fn oracle_convert_rate_lock_quantizes_half_up() {
    let raw = d(10_001, 2).checked_mul(d(117, 2)).expect("positive");
    assert_eq!(raw, d(1_170_117, 4));
    assert_eq!(
        raw.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero),
        d(11_701, 2)
    );
}

#[test]
fn oracle_convert_half_case_rounds_up() {
    let raw = d(201, 2).checked_mul(d(50, 2)).expect("positive");
    assert_eq!(raw, d(1_005, 3));
    assert_eq!(
        raw.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero),
        d(101, 2)
    );
}
