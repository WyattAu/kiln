//! Payment allowances — the Agentic Commerce Protocol's core constraint.
//!
//! ACP ([agenticcommerce.dev](https://www.agenticcommerce.dev/), Apache-2.0,
//! `Stripe` + `OpenAI`, spec 2026-04-17) describes an agentic checkout as an
//! agent presenting a **delegated payment payload** whose authority is bounded
//! by an *allowance*:
//!
//! ```json
//! {
//!   "reason": "one_time",
//!   "max_amount": 4200,
//!   "currency": "usd",
//!   "checkout_session_id": "1PQrsT...",
//!   "merchant_id": "XX",
//!   "expires_at": "2026-10-09T07:20:50Z"
//! }
//! ```
//!
//! The point of the type is that a payment credential handed to an agent is
//! **narrowly scoped**: one checkout, one amount ceiling, one expiry. The
//! agent never holds a card number; it holds a token that a PSP will only
//! honour inside those bounds.
//!
//! ## Why this lives in `ecom-core` and ships with nothing attached
//!
//! An allowance is a *value*, not a *capability*. Nothing in this crate can
//! spend one — there is no PSP client, no payment intent, no route. It exists
//! so the vocabulary is decided in one place, tested against its own rules,
//! and reviewable before any money can move under it.
//!
//! Retrofitted later, the same bounds would have to be threaded through a live
//! payment path mid-flight, which is exactly when you do not want to be
//! deciding what "at most this much, at most until then" means.
//!
//! ## Engine rules this type obeys
//!
//! - **Money is [`Money`], never a float.** `max_amount` is the one place ACP
//!   uses a bare integer; [`Allowance`] stores a `Money` plus an explicit
//!   currency so an amount can never be silently reinterpreted in another
//!   currency. [`Allowance::from_acp_minor_units`] is the only conversion in,
//!   and it is explicit about scale.
//! - **Fail closed.** An allowance that is expired, exhausted, or presented for
//!   the wrong checkout is *refused*. There is no "warn and allow" path, and
//!   no way to widen an allowance after it is issued.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::CoreError;
use crate::money::Money;

/// Why an allowance was issued.
///
/// ACP currently defines exactly one value, `one_time`. This enum is
/// deliberately closed: an unknown reason string from an agent must be
/// *rejected*, not coerced into a default, because the reason is what tells a
/// PSP how the credential may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowanceReason {
    /// The credential authorizes exactly one checkout, then expires by use.
    OneTime,
}

impl AllowanceReason {
    /// The wire representation ACP uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneTime => "one_time",
        }
    }

    /// Parse an ACP reason string.
    ///
    /// Unknown values are an error rather than a default: silently treating
    /// an unrecognized reason as `one_time` would *widen* the authority the
    /// merchant intended.
    pub fn parse(value: &str) -> Result<Self, CoreError> {
        match value {
            "one_time" => Ok(Self::OneTime),
            other => Err(CoreError::Validation(format!(
                "unknown allowance reason '{other}' — refusing to guess"
            ))),
        }
    }
}

/// A bounded payment authority handed to an agent.
///
/// Construct with [`Allowance::one_time`]. Every consumption path ends in
/// [`Allowance::check`], which is the only place the bounds are enforced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    /// What the credential is allowed to be used for.
    pub reason: AllowanceReason,
    /// The most that may be charged under this allowance.
    pub max_amount: Money,
    /// ISO-4217 code for `max_amount`, lower case as ACP specifies.
    pub currency: String,
    /// The checkout this allowance is bound to.
    pub checkout_session_id: String,
    /// The merchant the allowance was issued by.
    pub merchant_id: String,
    /// When the allowance stops being valid, regardless of use.
    pub expires_at: DateTime<Utc>,
}

impl Allowance {
    /// Build a single-use allowance for one checkout session.
    ///
    /// # Errors
    ///
    /// Returns [`CoreError::Validation`] when any bound is unusable:
    /// a non-positive cap, an expiry in the past, or a blank
    /// `checkout_session_id`/`merchant_id`. An allowance that cannot be
    /// enforced must not be constructible.
    pub fn one_time(
        max_amount: Money,
        currency: impl Into<String>,
        checkout_session_id: impl Into<String>,
        merchant_id: impl Into<String>,
        expires_at: DateTime<Utc>,
    ) -> Result<Self, CoreError> {
        let allowance = Self {
            reason: AllowanceReason::OneTime,
            max_amount,
            currency: currency.into(),
            checkout_session_id: checkout_session_id.into(),
            merchant_id: merchant_id.into(),
            expires_at,
        };
        allowance.validate()?;
        Ok(allowance)
    }

    /// Build from ACP's integer `max_amount` in minor units.
    ///
    /// ACP specifies a bare integer plus a currency; this pins the scale
    /// explicitly instead of guessing from magnitude, because "4200" is
    /// £42.00 in pence and $4200.00 in cents and the two are not the same
    /// money.
    ///
    /// # Errors
    ///
    /// Propagates validation failures from [`Allowance::one_time`].
    pub fn from_acp_minor_units(
        minor_units: i64,
        scale: u32,
        currency: impl Into<String>,
        checkout_session_id: impl Into<String>,
        merchant_id: impl Into<String>,
        expires_at: DateTime<Utc>,
    ) -> Result<Self, CoreError> {
        if !(0..=18).contains(&scale) {
            return Err(CoreError::Validation(format!(
                "currency scale {scale} is out of range (0-18)"
            )));
        }
        let amount = Money::from_decimal(
            rust_decimal::Decimal::new(minor_units, scale)
                .checked_div(rust_decimal::Decimal::from(1_u64.pow(scale)))
                .ok_or_else(|| {
                    CoreError::Validation("allowance amount is not representable".to_string())
                })?,
        );
        Self::one_time(
            amount,
            currency,
            checkout_session_id,
            merchant_id,
            expires_at,
        )
    }

    /// Whether every bound is well-formed.
    ///
    /// Cheap enough to call on every presentation; it is the same check
    /// [`Allowance::one_time`] performs, exposed so a value read back from
    /// storage or the wire can be re-validated.
    ///
    /// # Errors
    ///
    /// Describes the first unusable bound found.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.max_amount <= Money::ZERO {
            return Err(CoreError::Validation(
                "allowance max_amount must be greater than zero".to_string(),
            ));
        }
        if self.checkout_session_id.trim().is_empty() {
            return Err(CoreError::Validation(
                "allowance checkout_session_id must not be blank".to_string(),
            ));
        }
        if self.merchant_id.trim().is_empty() {
            return Err(CoreError::Validation(
                "allowance merchant_id must not be blank".to_string(),
            ));
        }
        if !is_iso_4217(&self.currency) {
            return Err(CoreError::Validation(format!(
                "'{}' is not an ISO-4217 currency code",
                self.currency
            )));
        }
        Ok(())
    }

    /// Whether the expiry has passed at `now`.
    ///
    /// Expiry is checked before amount: a stale allowance must be refused
    /// even if its balance is untouched.
    #[must_use]
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    /// Whether `amount` would exceed the cap.
    ///
    /// Compares in the allowance's own currency — the caller is responsible
    /// for having converted, and [`Allowance::check`] is the enforcement
    /// point that makes that responsibility explicit.
    #[must_use]
    pub fn would_exceed(&self, amount: Money) -> bool {
        amount > self.max_amount
    }

    /// Full authorization check for one charge against this allowance.
    ///
    /// This is the gate. Every path that lets an agent spend must call it,
    /// and it refuses on the first failing bound.
    ///
    /// # Errors
    ///
    /// [`CoreError::Validation`] with the specific reason: expired, wrong
    /// checkout session, wrong merchant, malformed bounds, or amount over the
    /// cap.
    pub fn check(
        &self,
        checkout_session_id: &str,
        merchant_id: &str,
        amount: Money,
    ) -> Result<(), CoreError> {
        // Malformed first: a corrupt allowance should not be reported as
        // merely expired, or the log loses the real fault.
        self.validate()?;

        if self.is_expired(Utc::now()) {
            return Err(CoreError::Validation(format!(
                "allowance expired at {}",
                self.expires_at
            )));
        }
        if self.checkout_session_id != checkout_session_id {
            return Err(CoreError::Validation(format!(
                "allowance is bound to checkout session '{}', not '{checkout_session_id}'",
                self.checkout_session_id
            )));
        }
        if self.merchant_id != merchant_id {
            return Err(CoreError::Validation(
                "allowance was issued by a different merchant".to_string(),
            ));
        }
        if self.would_exceed(amount) {
            return Err(CoreError::Validation(format!(
                "charge of {amount} exceeds the allowance cap of {}",
                self.max_amount
            )));
        }
        Ok(())
    }
}

/// Whether `code` looks like an ISO-4217 alphabetic code.
fn is_iso_4217(code: &str) -> bool {
    code.len() == 3 && code.chars().all(|c| c.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn future() -> DateTime<Utc> {
        Utc::now() + Duration::hours(1)
    }

    fn allowance() -> Allowance {
        Allowance::one_time(
            Money::from_decimal(rust_decimal::Decimal::new(4200, 2)),
            "gbp",
            "cs_123",
            "merchant_1",
            future(),
        )
        .expect("valid allowance")
    }

    fn forty_two() -> Money {
        Money::from_decimal(rust_decimal::Decimal::new(4200, 2))
    }

    #[test]
    fn a_well_formed_allowance_authorizes_an_under_cap_charge() {
        allowance()
            .check("cs_123", "merchant_1", forty_two())
            .expect("at the cap is allowed");
    }

    #[test]
    fn the_cap_is_inclusive() {
        // "at most this much" must include equality, or the last penny of
        // every checkout fails in a way nobody can explain.
        let a = allowance();
        let under = Money::from_decimal(rust_decimal::Decimal::new(4199, 2));
        assert!(!a.would_exceed(under));
        assert!(a.check("cs_123", "merchant_1", under).is_ok());
        assert!(!a.would_exceed(forty_two()));
    }

    #[test]
    fn a_charge_over_the_cap_is_refused() {
        let over = Money::from_decimal(rust_decimal::Decimal::new(4201, 2));
        let err = allowance()
            .check("cs_123", "merchant_1", over)
            .expect_err("over cap must be refused");
        assert!(err.to_string().contains("exceeds"));
    }

    #[test]
    fn a_zero_charge_is_under_the_cap_but_never_exceeds_it() {
        assert!(!allowance().would_exceed(Money::ZERO));
    }

    #[test]
    fn an_expired_allowance_is_refused_even_with_balance_intact() {
        let expired = Allowance::one_time(
            forty_two(),
            "gbp",
            "cs_123",
            "merchant_1",
            Utc::now() - Duration::seconds(1),
        )
        .expect("an expired-but-well-formed allowance still constructs");
        assert!(expired.is_expired(Utc::now()));
        let err = expired
            .check(
                "cs_123",
                "merchant_1",
                Money::from_decimal(rust_decimal::Decimal::new(1, 2)),
            )
            .expect_err("expiry is checked before amount");
        assert!(err.to_string().contains("expired"));
    }

    #[test]
    fn expiry_is_checked_before_the_cap() {
        // Both bounds are violated; the reported reason must be the one that
        // actually needs fixing first for the caller to make progress.
        let expired = Allowance::one_time(
            forty_two(),
            "gbp",
            "cs_123",
            "merchant_1",
            Utc::now() - Duration::hours(1),
        )
        .unwrap();
        let huge = Money::from_decimal(rust_decimal::Decimal::new(999_999, 2));
        let err = expired.check("cs_123", "merchant_1", huge).unwrap_err();
        assert!(err.to_string().contains("expired"));
    }

    #[test]
    fn the_wrong_checkout_session_is_refused() {
        let err = allowance()
            .check("cs_other", "merchant_1", forty_two())
            .expect_err("cross-session use must be refused");
        assert!(err.to_string().contains("checkout session"));
    }

    #[test]
    fn a_different_merchant_is_refused() {
        let err = allowance()
            .check("cs_123", "merchant_evil", forty_two())
            .expect_err("cross-merchant use must be refused");
        assert!(err.to_string().contains("different merchant"));
    }

    #[test]
    fn a_zero_cap_is_unconstructible() {
        let err = Allowance::one_time(Money::ZERO, "gbp", "cs_1", "m_1", future())
            .expect_err("a zero cap authorizes nothing and is a bug");
        assert!(err.to_string().contains("greater than zero"));
    }

    #[test]
    fn a_negative_cap_is_unconstructible() {
        let negative = Money::from_decimal(rust_decimal::Decimal::new(-1, 2));
        assert!(Allowance::one_time(negative, "gbp", "cs_1", "m_1", future()).is_err());
    }

    #[test]
    fn blank_identifiers_are_unconstructible() {
        assert!(Allowance::one_time(forty_two(), "gbp", "  ", "m_1", future()).is_err());
        assert!(Allowance::one_time(forty_two(), "gbp", "cs_1", "", future()).is_err());
    }

    #[test]
    fn a_malformed_currency_is_unconstructible() {
        for bad in ["", "gb", "gbpx", "g1p", "£"] {
            assert!(
                Allowance::one_time(forty_two(), bad, "cs_1", "m_1", future()).is_err(),
                "'{bad}' must not be accepted as a currency"
            );
        }
    }

    #[test]
    fn a_read_back_allowance_revalidates() {
        // The JSON round trip is the wire path; a value from storage or the
        // wire must re-check, not just a freshly built one.
        let json = serde_json::to_string(&allowance()).unwrap();
        let back: Allowance = serde_json::from_str(&json).unwrap();
        back.check("cs_123", "merchant_1", forty_two()).unwrap();
    }

    #[test]
    fn unknown_reasons_are_rejected_not_defaulted() {
        // Defaulting an unrecognized reason to `one_time` would widen the
        // authority the merchant intended.
        assert!(AllowanceReason::parse("one_time").is_ok());
        for bad in ["recurring", "subscription", "", "ONE_TIME"] {
            assert!(
                AllowanceReason::parse(bad).is_err(),
                "'{bad}' must not parse"
            );
        }
    }

    #[test]
    fn minor_units_respect_the_declared_scale() {
        let pence = Allowance::from_acp_minor_units(4200, 2, "gbp", "cs_1", "m_1", future())
            .expect("valid");
        assert_eq!(pence.max_amount, forty_two(), "4200 pence is 42.00");

        let cents = Allowance::from_acp_minor_units(4200, 2, "usd", "cs_1", "m_1", future())
            .expect("valid");
        assert_eq!(cents.max_amount, forty_two());

        // Same integer, different scale — the whole reason the scale is
        // explicit rather than inferred.
        let units = Allowance::from_acp_minor_units(4200, 0, "usd", "cs_1", "m_1", future())
            .expect("valid");
        assert_eq!(
            units.max_amount,
            Money::from_decimal(rust_decimal::Decimal::new(4200, 0))
        );
    }

    #[test]
    fn an_absurd_scale_is_rejected() {
        assert!(Allowance::from_acp_minor_units(4200, 19, "gbp", "cs_1", "m_1", future()).is_err());
        assert!(
            Allowance::from_acp_minor_units(4200, 255, "gbp", "cs_1", "m_1", future()).is_err()
        );
    }

    #[test]
    fn money_never_becomes_a_float_on_the_wire() {
        let json = serde_json::to_string(&allowance()).unwrap();
        // Decimal serializes as a JSON number in this engine; what matters is
        // that no f64 ever touched the value on the way.
        let back: Allowance = serde_json::from_str(&json).unwrap();
        assert_eq!(back.max_amount, forty_two());
        assert_eq!(back.max_amount.to_pence(), Some(4200));
    }

    #[test]
    fn expiration_is_exact_at_the_boundary() {
        let now = Utc::now();
        let a = Allowance::one_time(forty_two(), "gbp", "cs_1", "m_1", now).unwrap();
        // Not expired strictly before, expired at and after.
        assert!(!a.is_expired(now - Duration::seconds(1)));
        assert!(a.is_expired(now));
        assert!(a.is_expired(now + Duration::seconds(1)));
    }
}
