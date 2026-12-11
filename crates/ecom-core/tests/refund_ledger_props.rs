//! Property mirrors of `Omni/Refund.lean`.
//!
//! The spec proves 25 theorems over `Nat`; `crates/ecom-core/src/refund.rs`
//! checks the load-bearing ones against hand-picked examples. These are the
//! same statements as properties over arbitrary inputs, so the Rust side is
//! evidence for the spec rather than an illustration of it — research loop
//! iteration 22 (2026-10-17).
//!
//! Naming: each test names the Lean theorem it mirrors. Where the spec
//! reasons over unbounded `Nat` and this code over `u64`, the property is
//! *stronger* in the implementation (the `u64` domain is finite) but the
//! correspondence is only exact for states `captured <= u64::MAX` — see the
//! `Nat`/`u64` remark added to `Omni/Refund.lean` in the same iteration.

use ecom_core::refund::{RefundLedger, refund_release_roundtrip, release};
use proptest::prelude::*;

/// A reachable ledger: `captured` opened, then `refunded` taken in one
/// accepted refund. `None` when that refund would exceed the balance, which
/// is how the spec's gate behaves.
const fn reachable(captured: u64, refunded: u64) -> Option<RefundLedger> {
    RefundLedger::new(captured).refund(refunded)
}

/// The reconciliation identity the spec names as "the ledger property
/// reconciliation checks": `captured = refunded + refundable`.
const fn reconciles(l: &RefundLedger) -> bool {
    l.captured() == l.refunded() + l.refundable()
}

proptest! {
    #[test]
    fn refund_preserves_invariant(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000, n in 0u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        prop_assert!(l.invariant());
        prop_assert!(reconciles(&l));
        let n = n.min(l.refundable());
        let after = l.refund(n).expect("within balance");
        prop_assert!(after.invariant());
        prop_assert!(reconciles(&after));
    }

    #[test]
    fn refund_none_when_over(captured in 1u64..1_000_000_000, already in 0u64..1_000_000_000, over in 1u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        let n = l.refundable().saturating_add(over);
        prop_assert!(n > l.refundable());
        prop_assert!(l.refund(n).is_none());
    }

    #[test]
    fn refund_conserves(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000, n in 0u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        let n = n.min(l.refundable());
        let Some(after) = l.refund(n) else { return Ok(()) };
        prop_assert_eq!(after.captured(), l.captured());
        prop_assert_eq!(after.refunded(), l.refunded() + n);
        prop_assert_eq!(after.refundable(), l.refundable() - n);
        prop_assert!(reconciles(&after));
    }

    #[test]
    fn two_refunds_conserve(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000, n1 in 0u64..1_000_000, n2 in 0u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        let n1 = n1.min(l.refundable());
        let n2 = n2.min(l.refundable() - n1);
        let Some(after) = l.refund(n1).and_then(|l1| l1.refund(n2)) else { return Ok(()) };
        prop_assert_eq!(after.captured(), l.captured());
        prop_assert_eq!(after.refunded(), l.refunded() + n1 + n2);
        prop_assert!(reconciles(&after));
    }

    #[test]
    fn refund_zero_noop(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        prop_assert_eq!(l.refund(0), Some(l));
    }

    #[test]
    fn release_restores_refundable(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000, n in 1u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        if n > l.refunded() {
            prop_assert!(release(l, n).is_none());
        } else if let Some(after) = release(l, n) {
            prop_assert_eq!(after.captured(), l.captured());
            prop_assert_eq!(after.refunded(), l.refunded() - n);
            prop_assert_eq!(after.refundable(), l.refundable() + n);
            prop_assert!(after.invariant());
            prop_assert!(reconciles(&after));
        }
    }

    #[test]
    fn roundtrip_restores_the_ledger(captured in 0u64..1_000_000_000, already in 0u64..1_000_000_000, n in 0u64..1_000_000) {
        let Some(l) = reachable(captured, already.min(captured)) else { return Ok(()) };
        let n = n.min(l.refundable());
        prop_assert_eq!(refund_release_roundtrip(l, n), Some(l));
    }
}

/// The `u64` bound is not decorative: a full-balance ledger at `u64::MAX`
/// still reconciles, and one more minor unit is refused rather than wrapped.
/// This is the Rust half of the `Nat`/`u64` remark in `Omni/Refund.lean`.
#[test]
fn u64_bound_is_refused_not_wrapped() {
    let l = RefundLedger::new(u64::MAX);
    assert_eq!(l.refundable(), u64::MAX);
    assert_eq!(l.refund(1).map(|x| x.refunded()), Some(1));
    let full = l.refund(u64::MAX).expect("the whole balance");
    assert_eq!(full.refunded(), u64::MAX);
    assert_eq!(full.refundable(), 0);
    assert!(full.refund(1).is_none());
    assert!(reconciles(&full));
}
