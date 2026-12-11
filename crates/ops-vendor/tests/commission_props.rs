//! Property mirrors of `Omni/Commission.lean`.
//!
//! Same method as `refund_ledger_props.rs`: the spec proves conservation
//! over `Nat` with an integer basis-point rate, the implementation splits
//! `Money` by a `Decimal` percentage, and only the examples agree by
//! construction. These make the agreement evidence — research loop
//! iteration 23 (2026-10-17).
//!
//! One property here is *not* a mirror: `rounding_policy_is_half_away_from_zero`
//! records where the spec and the engine genuinely disagree about who gets
//! the half penny. See the module note in `crates/ops-vendor/src/commission.rs`.

use ecom_core::Money;
use ops_vendor::commission::{SplitError, split};
use proptest::prelude::*;
use rust_decimal::Decimal;

// Mirror of `split_conserves`: platform + vendor = subtotal, exactly.
proptest! {
    #[test]
    fn split_conserves_subtotal_exactly(pence in 0i64..50_000_000, percent in 0i64..10_000) {
        let subtotal = Money::from_pence(pence);
        let rate = Decimal::new(percent, 2); // 0.00% .. 100.00%
        let s = split(subtotal, rate).expect("rate in range");
        prop_assert_eq!(
            (s.vendor_amount + s.platform_amount).as_decimal(),
            subtotal.as_decimal()
        );
    }

    /// Mirror of `platform_le_subtotal`: the platform share can never
    /// exceed the subtotal, so a customer is never charged over the top.
    #[test]
    fn platform_share_never_exceeds_subtotal(pence in 0i64..50_000_000, percent in 0i64..10_000) {
        let subtotal = Money::from_pence(pence);
        let rate = Decimal::new(percent, 2);
        let s = split(subtotal, rate).expect("rate in range");
        prop_assert!(s.platform_amount.as_decimal() <= subtotal.as_decimal());
        prop_assert!(s.vendor_amount.as_decimal() >= Decimal::ZERO);
    }

    /// Mirror of `zero_rate_all_to_vendor` / `full_rate_all_to_platform`.
    #[test]
    fn rate_extremes_are_total(pence in 0i64..50_000_000) {
        let subtotal = Money::from_pence(pence);
        let zero = split(subtotal, Decimal::ZERO).expect("0% is in range");
        prop_assert_eq!(zero.platform_amount, Money::ZERO);
        prop_assert_eq!(zero.vendor_amount, subtotal);
        let full = split(subtotal, Decimal::from(100)).expect("100% is in range");
        prop_assert_eq!(full.platform_amount, subtotal);
        prop_assert_eq!(full.vendor_amount, Money::ZERO);
    }

    /// Mirror of `rate_ctor_refuses_overrange`: the spec's `BpsRate` is
    /// unconstructible above 100%; the engine checks at runtime and
    /// returns `Err`. Both total; only the mechanism differs.
    #[test]
    fn out_of_range_rates_are_refused(pence in 0i64..1_000_000, over in 1i64..10_000) {
        let subtotal = Money::from_pence(pence);
        let too_high = Decimal::from(100) + Decimal::new(over, 2);
        prop_assert!(matches!(
            split(subtotal, too_high),
            Err(SplitError::RateOutOfRange(_))
        ));
        let negative = -Decimal::new(over, 2);
        prop_assert!(matches!(
            split(subtotal, negative),
            Err(SplitError::RateOutOfRange(_))
        ));
    }

    /// Mirror of `remainder_goes_to_the_vendor`: whatever the exact
    /// proportional share does not claim is the vendor's, by construction.
    #[test]
    fn vendor_is_the_residual(pence in 0i64..5_000_000, percent in 0i64..10_000) {
        let subtotal = Money::from_pence(pence);
        let rate = Decimal::new(percent, 2);
        let s = split(subtotal, rate).expect("rate in range");
        prop_assert_eq!(
            s.vendor_amount.as_decimal(),
            subtotal.as_decimal() - s.platform_amount.as_decimal()
        );
    }
}

/// The one deliberate divergence from the spec, pinned as a test so it
/// cannot change silently.
///
/// `Omni/Commission.lean` defines the platform share as
/// `floor(subtotal × bps / 10000)` — truncation, so the vendor keeps the
/// half penny. The engine's workspace money law is
/// `RoundingStrategy::MidpointAwayFromZero`, so `split` rounds instead.
/// At subtotal 3p with a 50% rate the two disagree by one penny:
///
/// - spec (floor): platform 1p, vendor 2p
/// - engine (half away): platform 2p, vendor 1p
///
/// Conservation holds either way — that is the point of `split_conserves`,
/// and why the policy choice is not a correctness property. It is still a
/// money decision, so it is written down here and in the spec rather than
/// left to whichever rounding a refactor happens to pick.
#[test]
fn rounding_policy_is_half_away_from_zero() {
    let subtotal = Money::from_pence(3);
    let s = split(subtotal, Decimal::from(50)).expect("50% is in range");
    assert_eq!(s.platform_amount, Money::from_pence(2));
    assert_eq!(s.vendor_amount, Money::from_pence(1));
    // And the exact-half case is the only place it shows: 5p at 10% is
    // 0.5p, which rounds up here and would truncate to 0 under the spec.
    let s = split(Money::from_pence(5), Decimal::from(10)).expect("10% is in range");
    assert_eq!(s.platform_amount, Money::from_pence(1));
    assert_eq!(s.vendor_amount, Money::from_pence(4));
}
