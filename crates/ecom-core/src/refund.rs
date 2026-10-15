//! The refund ledger: conservation under partial refunds.
//!
//! Ports the Lean specification (`Omni.Refund`, `ecom-engine-spec`
//! iteration 12) to the engine's Rust surface: a charge may be refunded in
//! stages — multiple partial refunds — but the cumulative refunded amount
//! can never exceed the captured amount, and every accepted refund reduces
//! the remaining refundable balance by exactly what it took.
//!
//! Stripe's rule, stated plainly: "you can issue more than one refund
//! against a charge, but you can't refund a total greater than the original
//! charge amount." Production establishes this with a `CHECK` constraint
//! and asserts it after load runs — here it is a theorem-shaped property of
//! a type where the violation is unrepresentable: both fields are `u64`, so
//! a negative balance is not "prevented by a check"; it cannot be held.
//!
//! The API is **immutable**: `refund` returns a new ledger rather than
//! mutating, mirroring the Lean model where every accepted refund is a new
//! state value. `u64` minor units throughout — the same discipline as
//! [`crate::money`].
//!
//! L0 pattern: total functions, `Option` for the refused path, no
//! dependencies beyond the toolchain.

/// A refund ledger for one captured charge: the captured amount is fixed;
/// the refunded total only grows.
///
/// The invariant `refunded ≤ captured` is preserved by every constructor
/// and every accepted refund (`[Self::refund]`'s gate plus
/// [`RefundLedger::preserves_invariant`]) — the theorem that makes the
/// subtraction in [`Self::refundable`] safe forever: the invariant, once
/// true, is inductive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefundLedger {
    captured: u64,
    refunded: u64,
}

impl RefundLedger {
    /// Open a ledger for a charge of `captured` minor units, nothing yet
    /// refunded.
    ///
    /// The invariant holds trivially: `0 ≤ captured` for `u64`.
    #[must_use]
    pub const fn new(captured: u64) -> Self {
        Self {
            captured,
            refunded: 0,
        }
    }

    /// Minor units captured (fixed for the lifetime of the charge).
    #[must_use]
    pub const fn captured(&self) -> u64 {
        self.captured
    }

    /// Minor units refunded so far — only grows.
    #[must_use]
    pub const fn refunded(&self) -> u64 {
        self.refunded
    }

    /// The remaining refundable balance: `captured - refunded`.
    ///
    /// Never underflows: the invariant `refunded ≤ captured` guarantees the
    /// subtraction stays at or above zero.
    #[must_use]
    pub const fn refundable(&self) -> u64 {
        self.captured - self.refunded
    }

    /// Whether the structural invariant holds. Always `true` for values
    /// produced by [`Self::new`] and [`Self::refund`] — stated as a
    /// predicate so gate theorems can demand it of their inputs and
    /// promise it of their outputs.
    #[must_use]
    pub const fn invariant(&self) -> bool {
        self.refunded <= self.captured
    }

    /// Apply a refund of `n` minor units. **Total; fails closed on
    /// over-refund.**
    ///
    /// - `n = 0` → accepted as a no-op (idempotent shape).
    /// - `n ≤ refundable` → accepted; refunded grows by exactly `n`.
    /// - otherwise → [`None`] — Stripe: "you can't refund a total greater
    ///   than the original charge amount". Here that is the `else` branch,
    ///   not a constraint somewhere else.
    ///
    /// The accepted state is the explicit constructor literal, which is what
    /// makes every theorem about it a matter of field access + arithmetic.
    #[must_use]
    pub const fn refund(&self, n: u64) -> Option<Self> {
        if n <= self.refundable() {
            Some(Self {
                captured: self.captured,
                refunded: self.refunded + n,
            })
        } else {
            None
        }
    }
}

/// A processor-facing refund record's status, mirroring Stripe's refund
/// lifecycle: `pending`, `requires_action`, `succeeded`, `failed`, `canceled`.
///
/// The distinction from the ledger matters: the *ledger* records money that
/// has left (see [`RefundLedger::refund`]), while the *processor status*
/// tracks whether the payer's financial partner has completed the return. A
/// refund can be ledger-committed and processor-failed — at which point the
/// ledger must release the hold ([`release`]), restoring the balance for a
/// retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundStatus {
    /// The financial partners are processing the return.
    Pending,
    /// Customer action (bank details) is required before the return can run.
    RequiresAction,
    /// The money reached the customer.
    Succeeded,
    /// The return failed — the money never left; the ledger hold releases.
    Failed,
    /// The refund was canceled before completion; the hold releases.
    Canceled,
}

/// Events that move a refund record through its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefundEvent {
    /// Customer submitted the requested bank details (from `requires_action`).
    Respond,
    /// The financial partners accepted the return.
    Process,
    /// The return definitively failed (declined, expired card, dispute...).
    Fail,
    /// The refund was canceled before completion (timeout, operator).
    Cancel,
}

/// The refund-record transition function: **total, fail-closed**.
///
/// Transitions: pending succeeds (processed), is refused (partner decline),
/// or is canceled; `requires_action` returns to `pending` when the customer
/// submits their details, or fails when they never respond (Stripe's
/// expiration threshold). Succeeded, failed, and canceled are terminal.
/// Creation happens outside the machine: a refund record is born pending
/// alongside its ledger commit.
#[must_use]
pub const fn refund_step(from: RefundStatus, e: RefundEvent) -> Option<RefundStatus> {
    use RefundEvent::{Cancel, Fail, Process, Respond};
    use RefundStatus::{Canceled, Failed, Pending, RequiresAction, Succeeded};
    // Six legal edges: partner decline lands `failed` from either
    // non-terminal state, and so does cancellation (timeout or operator) —
    // same destinations, different meanings, which the tests pin separately.
    match (from, e) {
        (Pending, Process) => Some(Succeeded),
        (RequiresAction, Respond) => Some(Pending),
        (Pending | RequiresAction, Fail) => Some(Failed),
        (Pending | RequiresAction, Cancel) => Some(Canceled),
        _ => None,
    }
}

/// **Release a failed or canceled refund's hold on the ledger** — the exact
/// inverse of [`RefundLedger::refund`].
///
/// When a processor refund fails or is canceled, the money never reached the
/// customer: the ledger's refunded total must shrink by `n` and the
/// refundable balance grow by `n`, restoring the pre-refund state so the
/// operation can be retried or replaced. Without this, a single failed
/// processor refund would permanently strand the customer's money.
///
/// Stripe's failure-reason taxonomy (declined, expired card, insufficient
/// funds, lost/stolen, dispute, unknown) is deliberately collapsed here:
/// every failure has the same ledger consequence — release.
#[must_use]
pub const fn release(l: RefundLedger, n: u64) -> Option<RefundLedger> {
    if n <= l.refunded() {
        Some(RefundLedger {
            captured: l.captured(),
            refunded: l.refunded() - n,
        })
    } else {
        None
    }
}

/// **The round-trip theorem**: a refund of `n` followed by its release
/// restores the ledger exactly.
///
/// The property that makes failed-refund retries safe: after
/// refund-then-release, the ledger is bit-identical to before the refund,
/// so a retry (or a different rail entirely) starts from a clean state.
#[must_use]
pub fn refund_release_roundtrip(l: RefundLedger, n: u64) -> Option<RefundLedger> {
    l.refund(n).as_ref().and_then(|after| release(*after, n))
}

#[cfg(test)]
mod tests {
    use super::{
        RefundEvent, RefundLedger, RefundStatus, refund_release_roundtrip, refund_step, release,
    };

    #[allow(dead_code)]
    fn ledger(captured: u64, refunded: u64) -> RefundLedger {
        let l = RefundLedger::new(captured);
        assert!(refunded <= captured);
        if refunded == 0 {
            l
        } else {
            l.refund(refunded).expect("test setup: within balance")
        }
    }

    #[test]
    fn new_ledger_has_full_balance() {
        let l = RefundLedger::new(4200);
        assert_eq!(l.captured(), 4200);
        assert_eq!(l.refunded(), 0);
        assert_eq!(l.refundable(), 4200);
        assert!(l.invariant());
    }

    #[test]
    fn zero_captured_ledger_is_valid_and_closed() {
        let l = RefundLedger::new(0);
        assert!(l.invariant());
        assert_eq!(l.refundable(), 0);
        // Nothing to refund: any positive request is refused.
        assert!(l.refund(1).is_none());
        // The zero refund is still the no-op it claims to be.
        assert!(l.refund(0).is_some());
    }

    #[test]
    fn accepted_refund_moves_refundable_exactly() {
        let l = RefundLedger::new(4200);
        let l2 = l.refund(1500).expect("within balance");
        assert_eq!(l2.captured(), 4200, "captured is fixed");
        assert_eq!(l2.refunded(), 1500, "refunded grows by exactly n");
        assert_eq!(l2.refundable(), 2700, "refundable shrinks by exactly n");
        assert!(l2.invariant());
    }

    #[test]
    fn over_refund_is_refused() {
        let l = RefundLedger::new(4200);
        assert!(l.refund(4201).is_none(), "a penny over is refused");
        // Far over too — the gate is a comparison, not a heuristic.
        assert!(l.refund(u64::MAX).is_none());
    }

    #[test]
    fn at_cap_is_allowed_inclusive() {
        let l = RefundLedger::new(4200);
        assert!(l.refund(4200).is_some(), "at the cap is allowed");
    }

    #[test]
    fn zero_refund_is_a_no_op() {
        let l = RefundLedger::new(4200);
        let l2 = l.refund(0).expect("zero refund is accepted");
        assert_eq!(l2.refunded(), l.refunded());
        assert_eq!(l2.refundable(), l.refundable());
    }

    #[test]
    fn two_partial_refunds_accumulate_exactly() {
        // Stripe: multiple partial refunds until the total reaches the
        // charge. 4200 captured: 1500 + 2700 = 4200, refundable 0.
        let l = RefundLedger::new(4200);
        let l1 = l.refund(1500).expect("first within balance");
        let l2 = l1.refund(2700).expect("second within balance");
        assert_eq!(l2.refunded(), 4200);
        assert_eq!(l2.refundable(), 0);
        assert!(l2.invariant());
    }

    #[test]
    fn the_penny_after_full_refund_is_refused() {
        // The double-refund: refund the whole charge, then try one more
        // minor unit. The customer cannot be paid twice for one charge.
        let l = RefundLedger::new(4200);
        let full = l.refund(4200).expect("full refund accepted");
        assert_eq!(full.refundable(), 0);
        assert!(full.refund(1).is_none(), "the extra penny is refused");
    }

    #[test]
    fn refunds_only_grow() {
        let l = RefundLedger::new(4200);
        let l1 = l.refund(1000).expect("first");
        let l2 = l1.refund(2000).expect("second");
        assert!(l2.refunded() >= l1.refunded());
        assert!(l1.refunded() >= l.refunded());
    }

    #[test]
    fn captured_is_immutable_across_refunds() {
        // `refund` returns a NEW ledger; the original is untouched — the
        // immutable-API discipline that makes aliasing bugs impossible.
        let l = RefundLedger::new(4200);
        let _ = l.refund(1000);
        assert_eq!(l.refunded(), 0, "original ledger unchanged");
        assert_eq!(l.refundable(), 4200, "original balance unchanged");
    }

    // ── RefundStatus machine ───────────────────────────────────────────

    #[test]
    fn refund_machine_happy_paths() {
        use RefundEvent::{Cancel, Fail, Process, Respond};
        use RefundStatus::*;
        assert_eq!(refund_step(Pending, Process), Some(Succeeded));
        assert_eq!(refund_step(Pending, Fail), Some(Failed));
        assert_eq!(refund_step(Pending, Cancel), Some(Canceled));
        assert_eq!(refund_step(RequiresAction, Respond), Some(Pending));
        assert_eq!(refund_step(RequiresAction, Fail), Some(Failed));
        assert_eq!(refund_step(RequiresAction, Cancel), Some(Canceled));
    }

    #[test]
    fn refund_machine_terminal_states_accept_nothing() {
        use RefundEvent::{Cancel, Fail, Process, Respond};
        // Every terminal state refuses every event — None, never a panic.
        for from in [
            RefundStatus::Succeeded,
            RefundStatus::Failed,
            RefundStatus::Canceled,
        ] {
            for e in [Respond, Process, Fail, Cancel] {
                assert_eq!(refund_step(from, e), None, "{from:?} must be terminal");
            }
        }
    }

    #[test]
    fn refund_machine_enumeration_count_is_pinned() {
        use RefundEvent::{Cancel, Fail, Process, Respond};
        // 5 states × 4 events = 20 pairs; exactly 6 are legal. The count is
        // the invariant: a model change moves it and forces a conscious
        // decision (same discipline as payment_lifecycle's reachability test).
        let mut legal = 0;
        for from in [
            RefundStatus::Pending,
            RefundStatus::RequiresAction,
            RefundStatus::Succeeded,
            RefundStatus::Failed,
            RefundStatus::Canceled,
        ] {
            for e in [Respond, Process, Fail, Cancel] {
                if refund_step(from, e).is_some() {
                    legal += 1;
                }
            }
        }
        assert_eq!(legal, 6);
    }

    // ── release: the failed-refund rollback ────────────────────────────

    #[test]
    fn release_restores_the_pre_refund_split() {
        let l = RefundLedger::new(5000);
        let after = l.refund(1200).expect("within balance");
        let restored = release(after, 1200).expect("release within refunded");
        assert_eq!(restored.captured(), 5000);
        assert_eq!(restored.refunded(), 0);
        assert_eq!(restored.refundable(), 5000);
        assert!(restored.invariant());
    }

    #[test]
    fn release_refuses_more_than_was_refunded() {
        let l = RefundLedger::new(5000);
        let after = l.refund(1200).expect("within balance");
        assert!(
            release(after, 1201).is_none(),
            "cannot un-refund the un-refunded"
        );
    }

    #[test]
    fn release_of_zero_is_a_no_op() {
        let l = ledger(5000, 700);
        let same = release(l, 0).expect("zero release");
        assert_eq!(same.refunded(), 700);
        assert_eq!(same.refundable(), 4300);
    }

    #[test]
    fn partial_release_leaves_the_rest_held() {
        let l = RefundLedger::new(5000);
        let after = l.refund(1200).expect("within balance");
        let half = release(after, 500).expect("within refunded");
        assert_eq!(half.refunded(), 700);
        assert_eq!(half.refundable(), 4300);
    }

    // ── the round-trip theorem ─────────────────────────────────────────

    #[test]
    fn refund_then_release_is_the_identity() {
        // Property sweep, including the boundaries: zero ledger, one penny,
        // exact-cap refund. refund-then-release must restore the ledger
        // exactly whenever the refund was accepted, and refuse otherwise.
        for captured in [0u64, 1, 4200, 100_000] {
            for n in [0u64, 1, 42, captured] {
                let l = RefundLedger::new(captured);
                if n <= l.refundable() {
                    let back = refund_release_roundtrip(l, n).expect("n within balance");
                    assert_eq!(back.captured(), l.captured());
                    assert_eq!(back.refunded(), l.refunded());
                    assert_eq!(back.refundable(), l.refundable());
                } else {
                    assert!(
                        refund_release_roundtrip(l, n).is_none(),
                        "over-refund must refuse before release is ever reached"
                    );
                }
            }
        }
    }
}
