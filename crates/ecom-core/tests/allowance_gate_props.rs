//! Property mirrors of `Omni/Allowance.lean`.
//!
//! The ACP delegated-payment allowance is the estate's agent-spend gate:
//! `Allowance::check` is the only enforcement point and refuses on the
//! first failing bound, in a priority order the spec proves matters
//! (`gate_reports_expired_first` — expired and over-cap demand different
//! remediation, so the log must say which one applies). These properties
//! hold the Rust gate to the spec's statements over arbitrary inputs —
//! research loop iteration 28 (2026-10-17).

use ecom_core::Money;
use ecom_core::allowance::Allowance;
use proptest::prelude::*;

use chrono::Duration;
use chrono::Utc;

/// The spec's `goodAllowance`: valid, unexpired, bound to `cs_123` /
/// `merchant_1`, capped at 4200 pence.
fn good_allowance() -> Allowance {
    Allowance::one_time(
        Money::from_pence(4200),
        "gbp",
        "cs_123",
        "merchant_1",
        Utc::now() + Duration::hours(1),
    )
    .expect("valid allowance")
}

/// An otherwise-identical allowance whose expiry has passed.
fn expired_allowance() -> Allowance {
    Allowance::one_time(
        Money::from_pence(4200),
        "gbp",
        "cs_123",
        "merchant_1",
        Utc::now() - Duration::hours(1),
    )
    .expect("valid allowance")
}

proptest! {
    /// `gate_allows_at_cap` — "at most this much" includes equality; the
    /// last penny of every checkout depends on it.
    #[test]
    fn gate_allows_at_cap(charge in 0i64..=4200) {
        let a = good_allowance();
        prop_assert!(a.check("cs_123", "merchant_1", Money::from_pence(charge)).is_ok());
    }

    /// `gate_refuses_over_cap` — one penny over is refused, and the error
    /// names both numbers.
    #[test]
    fn gate_refuses_over_cap(over in 1i64..10_000) {
        let a = good_allowance();
        let err = a
            .check("cs_123", "merchant_1", Money::from_pence(4200 + over))
            .expect_err("over cap");
        prop_assert!(err.to_string().contains("exceeds the allowance cap"));
    }

    /// `gate_refuses_wrong_session` — the session binding IS the single-use
    /// mechanism; a stolen credential replayed on another checkout gains
    /// nothing.
    #[test]
    fn gate_refuses_wrong_session(charge in 0i64..=4200) {
        let a = good_allowance();
        prop_assert!(a.check("cs_other", "merchant_1", Money::from_pence(charge)).is_err());
    }

    /// `gate_refuses_wrong_merchant` — a credential presented to the wrong
    /// issuer gains nothing, even with every other bound satisfied.
    #[test]
    fn gate_refuses_wrong_merchant(charge in 0i64..=4200) {
        let a = good_allowance();
        prop_assert!(a.check("cs_123", "merchant_9", Money::from_pence(charge)).is_err());
    }

    /// `gate_reports_expired_first` — every bound violated at once, and the
    /// error still says "expired": re-issue and smaller-basket are
    /// different remediations, so the log must disambiguate.
    #[test]
    fn gate_reports_expired_first(charge in 0i64..10_000) {
        let a = expired_allowance();
        let err = a
            .check("cs_999", "merchant_9", Money::from_pence(charge.max(1)))
            .expect_err("expired");
        prop_assert!(err.to_string().contains("expired"), "got: {err}");
    }

    /// Malformed bounds are reported *before* expiry — a corrupt allowance
    /// must not be logged as merely stale, or the real fault is lost. This
    /// is the spec's first branch (`!wellFormed` before `expired`).
    #[test]
    fn malformed_is_reported_before_expired(pence in 0i64..1_000) {
        let a = Allowance::one_time(
            Money::from_pence(pence),
            "gbp",
            "cs_123",
            "merchant_1",
            Utc::now() - Duration::hours(1),
        );
        if pence == 0 {
            // Zero cap: construction itself refuses — malformed is
            // unconstructible through the smart constructor.
            prop_assert!(a.is_err());
            prop_assert!(a.err().unwrap().to_string().contains("greater than zero"));
        }
        // And a read-back value that bypasses the constructor is still
        // caught by `check`'s leading `validate()`.
        let mut zero = expired_allowance();
        zero.max_amount = Money::ZERO;
        let err = zero.check("cs_123", "merchant_1", Money::from_pence(1)).err().unwrap();
        prop_assert!(err.to_string().contains("greater than zero"), "got: {err}");
    }
}

/// `fromAcpMinorUnits` — the scale parameter is the whole point: the same
/// bare integer is 100× apart under the two readings, and the function
/// refuses to guess. (4200, scale 2) is £42.00 = 4200 pence; (4200, scale
/// 0) is £4200.00 = 420000 pence.
#[test]
fn acp_scale_is_explicit_not_inferred() {
    let now = Utc::now() + Duration::hours(1);
    let pence = Allowance::from_acp_minor_units(4200, 2, "gbp", "cs_1", "m_1", now)
        .expect("scale 2 is the pence reading");
    assert_eq!(pence.max_amount, Money::from_pence(4200));

    let units = Allowance::from_acp_minor_units(4200, 0, "gbp", "cs_1", "m_1", now)
        .expect("scale 0 is the whole-units reading");
    assert_eq!(units.max_amount, Money::from_pence(420_000));

    // Negative caps are refused by the constructor's validation, not
    // silently accepted because the wire integer said so.
    assert!(Allowance::from_acp_minor_units(-1, 2, "gbp", "cs_1", "m_1", now).is_err());
    // At the cap is allowed — the 100× gap must not have made the pence
    // reading accidentally over-cap.
    assert!(pence.check("cs_1", "m_1", Money::from_pence(4200)).is_ok());
}
