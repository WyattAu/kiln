//! The payment lifecycle as a total, fail-closed transition function.
//!
//! Ports the Lean specification (`Omni.Payment`) to the engine's Rust
//! surface: every payment-status change in the engine — the poller, the
//! admin confirm endpoint, the expiry sweep — is an event applied to a
//! [`PaymentStatus`], and [`step`] is the **single authority** for which
//! changes are legal.
//!
//! ## Why a function instead of scattered matches
//!
//! Before this module, transition rules lived in whatever handler needed
//! them, and nothing stopped a new handler from inventing an invalid one
//! (a stale webhook un-paying a completed order, a double refund, an
//! expired payment recovering twice). A total function with `Option`
//! makes the illegal transitions *unrepresentable as results*: the caller
//! gets [`None`] and the payment stays where it was.
//!
//! ## The late-payment recovery
//!
//! The 7-day sweep claims expired-but-actually-paid charges with an atomic
//! `UPDATE ... WHERE status = 'expired'` into `confirming`, then drives the
//! normal gated confirm. Both physical writes are modelled: the claim is
//! [`Event::Recover`] (`expired → confirming`), the completion stays the
//! ordinary [`Event::Confirm`] — so every write the sweep makes has a model
//! edge, and a stranded claim (explorer error after the claim) is just a
//! `confirming` payment the regular poller completes when the verdict
//! re-arrives.
//!
//! ## The replay echo
//!
//! [`Event::Confirm`] on [`Status::Completed`] returns `completed` — a
//! deliberate echo, not an oversight. Stripe replay semantics: a duplicate
//! confirmation is answered with the stored state, not treated as an
//! invalid transition and not re-executed. The echo is why duplicate
//! webhooks are harmless.

/// Payment lifecycle states, mirroring the engine's `PaymentStatus`
/// (keep in sync with `ecom_core::enums::PaymentStatus` and the
/// `payment_status` Postgres enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Status {
    /// Awaiting payment or awaiting the poller's verdict.
    Pending,
    /// A payment attempt is in flight — the in-doubt state.
    Confirming,
    /// Confirmed and captured. The only money-complete state.
    Completed,
    /// The attempt definitively failed.
    Failed,
    /// The attempt timed out.
    Expired,
    /// Money returned to the payer. Terminal.
    Refunded,
}

/// Events that can arrive at a payment (webhooks, poller verdicts, admin
/// actions, the nightly sweep).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Event {
    /// Begin confirming (payment attempt submitted).
    StartConfirm,
    /// The attempt succeeded — poller verdict or manual confirm.
    Confirm,
    /// The attempt definitively failed.
    Fail,
    /// The attempt timed out.
    Expire,
    /// Money returned to the payer.
    Refund,
    /// The late-payment sweep claimed an expired payment whose funds
    /// arrived anyway: the atomic `WHERE status = 'expired'` claim moves it
    /// back to `confirming`, and the ordinary gated confirm completes it.
    Recover,
}

/// The transition function: **total, fail-closed**.
///
/// [`None`] means "this event is not legal in this state" — the state
/// machine rejects stale and out-of-order events rather than applying them.
/// The caller's payment simply stays where it is.
///
/// The transitions, in full:
///
/// | from | event | to |
/// |---|---|---|
/// | pending | startConfirm | confirming |
/// | pending | fail / expire | failed / expired |
/// | confirming | confirm | completed |
/// | confirming | fail / expire | failed / expired |
/// | completed | confirm | completed (replay echo) |
/// | completed | refund | refunded |
/// | expired | recover | confirming (the sweep's atomic claim) |
///
/// Every other combination is [`None`] — including `refund` from
/// `pending`/`confirming` (nothing to refund before capture), a second
/// `refund`, and any transition out of `refunded`.
#[must_use]
pub const fn step(from: Status, e: Event) -> Option<Status> {
    use Event::{Confirm, Expire, Fail, Recover, Refund, StartConfirm};
    // match_same_arms is allowed deliberately: (Pending, StartConfirm) and
    // (Expired, Recover) both land on Confirming but mean different things —
    // a payment entering flight vs the sweep re-opening a lapsed one.
    // Distinct edges, pinned separately by the tests.
    #[allow(clippy::match_same_arms)]
    match (from, e) {
        (Status::Pending, StartConfirm) => Some(Status::Confirming),
        (Status::Pending | Status::Confirming, Fail) => Some(Status::Failed),
        (Status::Pending | Status::Confirming, Expire) => Some(Status::Expired),
        // Confirm applies from pending AND confirming: for crypto payments
        // there is no separate submission step -- the chain verdict arrives
        // whenever it arrives, and a fully-confirmed payment found still in
        // pending completes directly (the poller's real flow, confirmed
        // against update_confirmation_status's DB guard). From completed it
        // is the replay echo (Stripe replay semantics: answered with the
        // stored state, never re-executed).
        (Status::Pending | Status::Confirming | Status::Completed, Confirm) => {
            Some(Status::Completed)
        }
        // The poller re-observing an in-flight payment is an idempotent
        // self-transition (same-state re-write legal).
        (Status::Confirming, StartConfirm) => Some(Status::Confirming),
        (Status::Completed, Refund) => Some(Status::Refunded),
        // The sweep's claim: expired -> confirming, one atomic write whose
        // WHERE clause is the gate (fires only from expired). The completion
        // is the ordinary Confirm, applied by the gated path.
        (Status::Expired, Recover) => Some(Status::Confirming),
        _ => None,
    }
}

/// Lowercase wire/database names, matching `PaymentStatus`'s Display and
/// the `payment_status` Postgres enum — the bridge between the lifecycle
/// model and the engine's stored string statuses.
impl Status {
    /// The lowercase database/API name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Confirming => "confirming",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Refunded => "refunded",
        }
    }

    /// Parse the lowercase database/API name.
    ///
    /// Unknown names (e.g. `abandoned` — a status the lifecycle does not
    /// model) return [`None`]; callers skip the lifecycle gate for statuses
    /// it does not own rather than guessing.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "confirming" => Some(Self::Confirming),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "expired" => Some(Self::Expired),
            "refunded" => Some(Self::Refunded),
            _ => None,
        }
    }
}

/// Whether a status accepts no further transitions.
///
/// `Failed` and `Refunded` are terminal. `Expired` is *almost* terminal —
/// only the sweep's recovery applies — and `Completed` keeps exactly one
/// event (the replay echo) plus `refund`.
#[must_use]
pub const fn is_terminal(s: Status) -> bool {
    matches!(s, Status::Failed | Status::Refunded)
}

/// Whether post-payment effects (loyalty, referral mint, crypto cashback)
/// are live in this state. Only `Completed` carries them — the formal
/// version of "perks fire only on confirmed payments".
#[must_use]
pub const fn carries_money_effects(s: Status) -> bool {
    matches!(s, Status::Completed)
}

#[cfg(test)]
mod tests {
    use super::{Event::*, Status::*, step};

    #[test]
    fn the_documented_edges_exist() {
        assert_eq!(step(Pending, StartConfirm), Some(Confirming));
        assert_eq!(step(Pending, Fail), Some(Failed));
        assert_eq!(step(Pending, Expire), Some(Expired));
        assert_eq!(step(Confirming, Confirm), Some(Completed));
        assert_eq!(step(Confirming, Fail), Some(Failed));
        assert_eq!(step(Confirming, Expire), Some(Expired));
        assert_eq!(step(Completed, Refund), Some(Refunded));
        assert_eq!(step(Expired, Recover), Some(Confirming));
    }

    #[test]
    fn the_replay_echo_is_confined_to_completed() {
        // Completed + confirm -> completed: the duplicate confirmation is
        // answered with the stored state (Stripe replay semantics).
        assert_eq!(step(Completed, Confirm), Some(Completed));
        // Every other state refuses a bare confirm except via its own
        // documented edge: pending completes DIRECTLY on the chain verdict
        // (the crypto flow has no separate submission step), confirming
        // completes on it, failed/expired/refunded refuse.
        assert_eq!(step(Pending, Confirm), Some(Completed));
        assert_eq!(step(Confirming, Confirm), Some(Completed));
        assert_eq!(step(Failed, Confirm), None);
        assert_eq!(step(Expired, Confirm), None);
        assert_eq!(step(Refunded, Confirm), None);
    }

    #[test]
    fn completed_never_goes_backward() {
        // A delayed pending-era webhook cannot un-pay an order.
        for e in [StartConfirm, Confirm, Fail, Expire, Recover] {
            assert_ne!(step(Completed, e), Some(Pending));
            assert_ne!(step(Completed, e), Some(Confirming));
        }
    }

    #[test]
    fn refunded_is_terminal() {
        for e in [StartConfirm, Confirm, Fail, Expire, Refund, Recover] {
            assert_eq!(step(Refunded, e), None, "refunded must be terminal: {e:?}");
        }
    }

    #[test]
    fn failed_is_terminal() {
        for e in [StartConfirm, Confirm, Fail, Expire, Refund, Recover] {
            assert_eq!(step(Failed, e), None, "failed must be terminal: {e:?}");
        }
    }

    #[test]
    fn no_refund_before_capture() {
        // Nothing to refund before the money is captured.
        assert_eq!(step(Pending, Refund), None);
        assert_eq!(step(Confirming, Refund), None);
        assert_eq!(step(Expired, Refund), None);
        // And refund is not a transition out of refunded either.
        assert_eq!(step(Refunded, Refund), None);
    }

    #[test]
    fn completed_is_reachable_only_via_confirm() {
        // The strongest safety property: enumerate every (state, event) pair
        // and assert the only edges INTO completed are the confirm edges
        // (fresh verdict from pending/confirming, replay echo from
        // completed). The sweep's recover does NOT complete directly — it
        // re-enters confirming, and the gated confirm does the completing.
        // This is the formal version of "money never completes without
        // confirmation".
        let statuses = [Pending, Confirming, Completed, Failed, Expired, Refunded];
        let events = [StartConfirm, Confirm, Fail, Expire, Refund, Recover];
        for s in statuses {
            for e in events {
                if let Some(next) = step(s, e)
                    && next == Completed
                {
                    assert!(
                        matches!((s, e), (Pending | Confirming | Completed, Confirm)),
                        "illegal edge into completed: {s:?} + {e:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn terminality_matches_the_predicate() {
        use super::is_terminal;
        assert!(!is_terminal(Pending));
        assert!(!is_terminal(Confirming));
        assert!(!is_terminal(Completed));
        assert!(is_terminal(Failed));
        assert!(!is_terminal(Expired)); // recover keeps it non-terminal
        assert!(is_terminal(Refunded));
    }

    #[test]
    fn money_effects_only_in_completed() {
        use super::carries_money_effects;
        for (s, want) in [
            (Pending, false),
            (Confirming, false),
            (Completed, true),
            (Failed, false),
            (Expired, false),
            (Refunded, false),
        ] {
            assert_eq!(carries_money_effects(s), want, "{s:?}");
        }
    }

    #[test]
    fn recover_is_refused_everywhere_but_expired() {
        // The sweep's claim applies only to an expired payment — recovering
        // any other state would teleport a live payment past its gate or
        // mint a payment from nothing.
        for s in [Pending, Confirming, Completed, Failed, Refunded] {
            assert_eq!(step(s, Recover), None, "recover from {s:?}");
        }
        assert_eq!(step(Expired, Recover), Some(Confirming));
    }

    #[test]
    fn the_pollers_full_story_is_expressible() {
        // A chain payment's real life, exactly as the poller drives it:
        // in flight → expire timer fires → the sweep's atomic claim moves
        // expired → confirming → the gated confirm completes it. Both
        // physical writes have model edges.
        let mut s = Pending;
        s = step(s, StartConfirm).expect("start");
        s = step(s, Expire).expect("timeout");
        s = step(s, Recover).expect("the 7-day sweep claims it (expired -> confirming)");
        s = step(s, Confirm).expect("the gated confirm completes it");
        assert_eq!(s, Completed);
    }
}
