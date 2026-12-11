//! The points ledger: a balance that cannot go negative, and cannot be
//! spent twice.
//!
//! Ports the Lean specification (`Omni.Loyalty`, `ecom-engine-spec` cycle 3
//! iteration 7) to the engine's Rust surface. Points are a *second* value
//! ledger living beside money: value the customer has already earned and
//! the house has already recognised. Its arithmetic cannot break — it is
//! integer addition — so the property worth making unrepresentable is
//! **overdraw**: a balance spent more than once.
//!
//! ## Why this lives in `ecom-core` and not in the repository
//!
//! The loyalty ledger predates this module as pure SQL in
//! `loyalty_repo::redeem`: read the balance `FOR UPDATE`, compare, write.
//! That is correct — but its guard is a hand-written comparison in a
//! string literal, so nothing in the test suite can reach it. Moving the
//! *decision* into a pure function makes the invariant a unit under
//! property test (`tests/loyalty_points_props.rs`), and leaves the
//! repository responsible only for the part that genuinely needs the
//! database: the row lock.
//!
//! `u64` points throughout, matching [`crate::refund`] and [`crate::money`]
//! rather than the `i32` column type — the conversion happens once, at the
//! repository boundary. A negative balance is not "prevented by a check";
//! it cannot be held.
//!
//! L0 pattern: total functions, `Option` for the refused path, no
//! dependencies beyond the toolchain.

/// A points ledger for one customer: a balance that only accrues upward
/// and is only ever reduced by an *accepted* redemption.
///
/// The invariant `redeemed ≤ earned` is preserved by every operation —
/// [`Self::redeem`]'s gate is the only writer that reduces the balance, and
/// it refuses rather than wrapping. The concurrency half of the property
/// (two simultaneous redemptions of the same balance) is the repository's
/// row lock, not this type's; see [`Self::redeem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PointsLedger {
    balance: u64,
}

impl PointsLedger {
    /// A ledger holding `balance` points — the state a loaded account row
    /// is in.
    #[must_use]
    pub const fn new(balance: u64) -> Self {
        Self { balance }
    }

    /// The current balance.
    #[must_use]
    pub const fn balance(&self) -> u64 {
        self.balance
    }

    /// **Accrue** points. Monotone: the balance never decreases, and the
    /// caller cannot accidentally "accrue" a negative adjustment — that is
    /// a redemption, and it goes through [`Self::redeem`].
    #[must_use]
    pub const fn accrue(&self, points: u64) -> Self {
        Self {
            balance: self.balance + points,
        }
    }

    /// **Redeem** `points`, or refuse.
    ///
    /// Returns the new ledger, or [`None`] when the balance is short — in
    /// which case the ledger is left untouched. Refusal is a *value*, not
    /// an error: an insufficient balance is a normal business outcome, and
    /// a caller that pattern-matches it is the point of the design.
    ///
    /// Redeeming zero is a no-op that returns `Some(self)`, so a retried
    /// request cannot change the balance twice.
    ///
    /// This function is the **whole** of the overdraw guard. It is pure and
    /// single-threaded; the ordering guarantee that makes it sufficient
    /// under concurrency — read and write under the same row lock — belongs
    /// to the repository that calls it (`loyalty_repo::redeem` selects
    /// `FOR UPDATE`, calls this, then writes the accepted balance).
    #[must_use]
    pub const fn redeem(&self, points: u64) -> Option<Self> {
        if self.balance < points {
            None
        } else {
            Some(Self {
                balance: self.balance - points,
            })
        }
    }

    /// Whether `points` can be redeemed from this balance — the gate on
    /// its own, for callers that only need the decision.
    #[must_use]
    pub const fn can_redeem(&self, points: u64) -> bool {
        self.balance >= points
    }
}

#[cfg(test)]
mod tests {
    use super::PointsLedger;

    #[test]
    fn accrual_is_monotone() {
        let l = PointsLedger::new(10);
        assert_eq!(l.accrue(5).balance(), 15);
        assert_eq!(l.accrue(0).balance(), 10);
    }

    #[test]
    fn redemption_refuses_without_touching_the_balance() {
        let l = PointsLedger::new(10);
        assert_eq!(l.redeem(11), None);
        assert_eq!(
            l.balance(),
            10,
            "a refused redemption must not move the balance"
        );
    }

    #[test]
    fn redemption_to_zero_is_accepted() {
        assert_eq!(
            PointsLedger::new(10).redeem(10).map(|l| l.balance()),
            Some(0)
        );
    }

    #[test]
    fn zero_redemption_is_a_no_op() {
        let l = PointsLedger::new(10);
        assert_eq!(l.redeem(0), Some(l));
    }

    #[test]
    fn can_redeem_agrees_with_redeem() {
        let l = PointsLedger::new(10);
        assert!(l.can_redeem(10));
        assert!(!l.can_redeem(11));
    }
}
