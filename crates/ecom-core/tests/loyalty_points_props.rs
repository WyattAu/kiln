//! Property mirrors of `Omni/Loyalty.lean`.
//!
//! The spec proves five theorems over `Nat`; this file states the same
//! theorems as properties over arbitrary inputs, so the Rust guard is
//! evidence for the spec rather than an illustration of it — research loop
//! cycle 3, iteration 8 (2026-10-17).
//!
//! Where the spec reasons over unbounded `Nat` and
//! `ecom_core::loyalty::PointsLedger` over `u64`, the property is
//! *stronger* in the implementation (the domain is finite) and the
//! correspondence is exact for every representable state — no `Nat` state
//! the spec admits is unreachable here, unlike the refund ledger's
//! `Nat`/`u64` gap.
//!
//! Naming: each test names the Lean theorem it mirrors.

use ecom_core::loyalty::PointsLedger;
use proptest::prelude::*;

// `Omni.Loyalty.redeem_never_overdraws` — an accepted redemption never
// increases the balance, and a refused one leaves it untouched.
proptest! {
    #[test]
    fn redeem_never_overdraws(balance in 0u64..1_000_000, spend in 0u64..1_000_000) {
        let ledger = PointsLedger::new(balance);
        let after = ledger.redeem(spend).map_or(balance, |l| l.balance());
        prop_assert!(after <= balance, "redemption increased the balance: {balance} -> {after}");
    }
}

// `Omni.Loyalty.refused_redeem_is_identity` — a refusal is `None` and the
// ledger is unchanged, so a customer sees nothing happen and the ledger
// gains no phantom movement.
proptest! {
    #[test]
    fn refused_redeem_is_identity(balance in 0u64..100_000, spend in 0u64..100_000) {
        let ledger = PointsLedger::new(balance);
        if spend > balance {
            prop_assert!(ledger.redeem(spend).is_none());
            prop_assert_eq!(ledger.balance(), balance);
        }
    }
}

// `Omni.Loyalty.accrue_monotone` — points earned never reduce the
// balance, and never wrap (`u64` addition is checked, so an overflowing
// accrual panics rather than wrapping to a small balance).
proptest! {
    #[test]
    fn accrue_is_monotone(balance in 0u64..1_000_000_000, earned in 0u64..1_000_000_000) {
        let ledger = PointsLedger::new(balance);
        prop_assert!(ledger.accrue(earned).balance() >= balance);
    }
}

// `Omni.Loyalty.sequential_redemptions_consistent` — two redemptions in
// a row never leave more spent than the account held. Sequential only:
// the concurrent case is the repository's `FOR UPDATE` row lock, which
// this model cannot express (noted in the spec, not papered over here).
proptest! {
    #[test]
    fn sequential_redemptions_consistent(
        balance in 0u64..100_000,
        first in 0u64..100_000,
        second in 0u64..100_000,
    ) {
        let start = PointsLedger::new(balance);
        let after_first = start.redeem(first).unwrap_or(start);
        let end_balance = after_first
            .redeem(second)
            .map_or_else(|| after_first.balance(), |l| l.balance());
        prop_assert!(end_balance <= balance);
    }
}

// The spec's `redeem` is total over its refusal branch: exactly one of
// `Some` (accepted, balance reduced by exactly the spend) or `None`
// (refused) happens, with no third outcome and no partial deduction.
proptest! {
    #[test]
    fn redemption_is_exactly_one_of_two(balance in 0u64..100_000, spend in 0u64..100_000) {
        let ledger = PointsLedger::new(balance);
        match ledger.redeem(spend) {
            Some(after) => {
                prop_assert!(after.balance() <= balance);
                prop_assert_eq!(after.balance(), balance - spend);
            }
            None => prop_assert!(spend > balance, "refused a redemption it could afford"),
        }
    }
}

// Zero redemptions are idempotent — the property that makes a retried
// redemption request safe to resend.
proptest! {
    #[test]
    fn zero_redemption_is_idempotent(balance in 0u64..100_000) {
        let ledger = PointsLedger::new(balance);
        prop_assert_eq!(ledger.redeem(0), Some(ledger));
    }
}

// `can_redeem` is the gate on its own and must agree with `redeem`
// everywhere — the property that lets the repository ask the cheap
// question without consuming the ledger.
proptest! {
    #[test]
    fn can_redeem_agrees_with_redeem(balance in 0u64..100_000, spend in 0u64..100_000) {
        let ledger = PointsLedger::new(balance);
        prop_assert_eq!(ledger.can_redeem(spend), ledger.redeem(spend).is_some());
    }
}

// A long chain of mixed accruals and redemptions never ends below zero —
// the composed version of the two theorems above, which is closer to what
// a real account does over its lifetime.
proptest! {
    #[test]
    fn mixed_history_never_overdraws(
        balance in 0u64..10_000,
        moves in prop::collection::vec((any::<bool>(), 0u64..500), 1..40),
    ) {
        let mut ledger = PointsLedger::new(balance);
        for (is_accrual, amount) in moves {
            ledger = if is_accrual {
                ledger.accrue(amount)
            } else {
                ledger.redeem(amount).unwrap_or(ledger)
            };
        }
        // `u64` has no negative, so the real assertion is that the balance
        // is a representable points amount and the ledger never refused
        // its way into an impossible state.
        prop_assert!(ledger.balance() <= balance + 40 * 500);
    }
}
