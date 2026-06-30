//! Monetary amount and currency types.
//!
//! [`Money`] is the canonical type for all financial values in the
//! platform. It wraps [`rust_decimal::Decimal`] to guarantee exact
//! fixed-point arithmetic (no `f64` precision loss) and forbids `NaN` or
//! `Infinity` at deserialization time. All monetary arithmetic in the
//! codebase MUST go through this type or its checked helpers.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;

/// A monetary amount with currency. Always use this instead of f64 for money.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct Money {
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub currency: Currency,
}

/// Supported currencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[allow(missing_docs)]
pub enum Currency {
    Gbp,
    Usd,
    Eur,
    Sek,
}

impl Money {
    /// Create a GBP amount.
    #[must_use]
    pub const fn gbp(amount: Decimal) -> Self {
        Self {
            amount,
            currency: Currency::Gbp,
        }
    }

    /// Create a USD amount.
    #[must_use]
    pub const fn usd(amount: Decimal) -> Self {
        Self {
            amount,
            currency: Currency::Usd,
        }
    }

    /// Create a EUR amount.
    #[must_use]
    pub const fn eur(amount: Decimal) -> Self {
        Self {
            amount,
            currency: Currency::Eur,
        }
    }

    /// Create a SEK amount.
    #[must_use]
    pub const fn sek(amount: Decimal) -> Self {
        Self {
            amount,
            currency: Currency::Sek,
        }
    }

    /// Create a zero amount in the given currency.
    #[must_use]
    pub const fn zero(currency: Currency) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    /// Checked addition. Returns None if currencies differ or overflow.
    #[must_use]
    pub fn checked_add(self, other: &Self) -> Option<Self> {
        if self.currency != other.currency {
            return None;
        }
        Some(Self {
            amount: self.amount.checked_add(other.amount)?,
            currency: self.currency,
        })
    }

    /// Checked subtraction. Returns None if currencies differ or underflow.
    #[must_use]
    pub fn checked_sub(self, other: &Self) -> Option<Self> {
        if self.currency != other.currency {
            return None;
        }
        Some(Self {
            amount: self.amount.checked_sub(other.amount)?,
            currency: self.currency,
        })
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let symbol = match self.currency {
            Currency::Gbp => "\u{00a3}",
            Currency::Usd => "$",
            Currency::Eur => "\u{20ac}",
            Currency::Sek => "kr",
        };
        write!(f, "{symbol}{:.2}", self.amount.round_dp(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    // ── Creation ───────────────────────────────────────────────────────

    #[test]
    fn money_gbp_creation() {
        let m = Money::gbp(d("19.99"));
        assert_eq!(m.amount, d("19.99"));
        assert_eq!(m.currency, Currency::Gbp);
    }

    #[test]
    fn money_zero_gbp() {
        let m = Money::zero(Currency::Gbp);
        assert_eq!(m.amount, Decimal::ZERO);
        assert_eq!(m.currency, Currency::Gbp);
    }

    #[test]
    fn money_zero_usd() {
        let m = Money::zero(Currency::Usd);
        assert_eq!(m.amount, Decimal::ZERO);
        assert_eq!(m.currency, Currency::Usd);
    }

    #[test]
    fn money_zero_eur() {
        let m = Money::zero(Currency::Eur);
        assert_eq!(m.amount, Decimal::ZERO);
        assert_eq!(m.currency, Currency::Eur);
    }

    #[test]
    fn money_manual_creation_usd() {
        let m = Money {
            amount: d("29.99"),
            currency: Currency::Usd,
        };
        assert_eq!(m.amount, d("29.99"));
        assert_eq!(m.currency, Currency::Usd);
    }

    #[test]
    fn money_manual_creation_eur() {
        let m = Money {
            amount: d("14.50"),
            currency: Currency::Eur,
        };
        assert_eq!(m.amount, d("14.50"));
        assert_eq!(m.currency, Currency::Eur);
    }

    #[test]
    fn money_sek_creation() {
        let m = Money::sek(d("99.00"));
        assert_eq!(m.amount, d("99.00"));
        assert_eq!(m.currency, Currency::Sek);
    }

    #[test]
    fn money_zero_sek() {
        let m = Money::zero(Currency::Sek);
        assert_eq!(m.amount, Decimal::ZERO);
        assert_eq!(m.currency, Currency::Sek);
    }

    // ── Display ────────────────────────────────────────────────────────

    #[test]
    fn money_display_gbp() {
        let m = Money::gbp(d("19.99"));
        assert_eq!(format!("{m}"), "\u{00a3}19.99");
    }

    #[test]
    fn money_display_zero() {
        let m = Money::gbp(d("0"));
        assert_eq!(format!("{m}"), "\u{00a3}0.00");
    }

    #[test]
    fn money_display_usd() {
        let m = Money {
            amount: d("49.95"),
            currency: Currency::Usd,
        };
        assert_eq!(format!("{m}"), "$49.95");
    }

    #[test]
    fn money_display_eur() {
        let m = Money {
            amount: d("123.45"),
            currency: Currency::Eur,
        };
        assert_eq!(format!("{m}"), "\u{20ac}123.45");
    }

    #[test]
    fn money_display_sek() {
        let m = Money::sek(d("150.00"));
        assert_eq!(format!("{m}"), "kr150.00");
    }

    #[test]
    fn money_display_rounds_to_two_dp() {
        let m = Money::gbp(d("19.999"));
        assert_eq!(format!("{m}"), "\u{00a3}20.00");
    }

    #[test]
    fn money_display_large_amount() {
        let m = Money::gbp(d("1000000.00"));
        assert_eq!(format!("{m}"), "\u{00a3}1000000.00");
    }

    // ── Addition ───────────────────────────────────────────────────────

    #[test]
    fn money_add_same_currency() {
        let a = Money::gbp(d("10.00"));
        let b = Money::gbp(d("5.50"));
        let result = a.checked_add(&b).unwrap();
        assert_eq!(result.amount, d("15.50"));
        assert_eq!(result.currency, Currency::Gbp);
    }

    #[test]
    fn money_add_usd() {
        let a = Money {
            amount: d("20.00"),
            currency: Currency::Usd,
        };
        let b = Money {
            amount: d("7.50"),
            currency: Currency::Usd,
        };
        let result = a.checked_add(&b).unwrap();
        assert_eq!(result.amount, d("27.50"));
        assert_eq!(result.currency, Currency::Usd);
    }

    #[test]
    fn money_add_eur() {
        let a = Money {
            amount: d("10.00"),
            currency: Currency::Eur,
        };
        let b = Money {
            amount: d("5.00"),
            currency: Currency::Eur,
        };
        let result = a.checked_add(&b).unwrap();
        assert_eq!(result.amount, d("15.00"));
        assert_eq!(result.currency, Currency::Eur);
    }

    #[test]
    fn money_add_zero() {
        let a = Money::gbp(d("10.00"));
        let b = Money::zero(Currency::Gbp);
        let result = a.checked_add(&b).unwrap();
        assert_eq!(result.amount, d("10.00"));
    }

    #[test]
    fn money_add_different_currency_returns_none() {
        let a = Money::gbp(d("10.00"));
        let b = Money {
            amount: d("5.00"),
            currency: Currency::Usd,
        };
        assert!(a.checked_add(&b).is_none());
    }

    #[test]
    fn money_add_gbp_usd_returns_none() {
        let a = Money::gbp(d("10.00"));
        let b = Money {
            amount: d("10.00"),
            currency: Currency::Usd,
        };
        assert!(a.checked_add(&b).is_none());
    }

    #[test]
    fn money_add_usd_eur_returns_none() {
        let a = Money {
            amount: d("10.00"),
            currency: Currency::Usd,
        };
        let b = Money {
            amount: d("10.00"),
            currency: Currency::Eur,
        };
        assert!(a.checked_add(&b).is_none());
    }

    // ── Subtraction ────────────────────────────────────────────────────

    #[test]
    fn money_sub_same_currency() {
        let a = Money::gbp(d("10.00"));
        let b = Money::gbp(d("3.00"));
        let result = a.checked_sub(&b).unwrap();
        assert_eq!(result.amount, d("7.00"));
        assert_eq!(result.currency, Currency::Gbp);
    }

    #[test]
    fn money_sub_exact_amount() {
        let a = Money::gbp(d("10.00"));
        let b = Money::gbp(d("10.00"));
        let result = a.checked_sub(&b).unwrap();
        assert_eq!(result.amount, Decimal::ZERO);
    }

    #[test]
    fn money_sub_different_currency_returns_none() {
        let a = Money::gbp(d("10.00"));
        let b = Money {
            amount: d("5.00"),
            currency: Currency::Eur,
        };
        assert!(a.checked_sub(&b).is_none());
    }

    #[test]
    fn money_sub_underflow_produces_negative() {
        let a = Money::gbp(d("5.00"));
        let b = Money::gbp(d("10.00"));
        let result = a.checked_sub(&b).unwrap();
        assert_eq!(result.amount, d("-5.00"));
    }

    // ── Comparison ─────────────────────────────────────────────────────

    #[test]
    fn money_equality_same_amount_and_currency() {
        let a = Money::gbp(d("10.00"));
        let b = Money::gbp(d("10.00"));
        assert_eq!(a, b);
    }

    #[test]
    fn money_inequality_different_amount() {
        let a = Money::gbp(d("10.00"));
        let b = Money::gbp(d("20.00"));
        assert_ne!(a, b);
    }

    #[test]
    fn money_inequality_different_currency() {
        let a = Money::gbp(d("10.00"));
        let b = Money {
            amount: d("10.00"),
            currency: Currency::Usd,
        };
        assert_ne!(a, b);
    }

    #[test]
    fn money_clone() {
        let a = Money::gbp(d("42.50"));
        let b = a;
        assert_eq!(a, b);
    }

    #[test]
    fn money_copy() {
        let a = Money::gbp(d("42.50"));
        let b = a;
        assert_eq!(a, b);
    }

    // ── Serialization ──────────────────────────────────────────────────

    #[test]
    fn money_serde_roundtrip_gbp() {
        let m = Money::gbp(d("19.99"));
        let json = serde_json::to_string(&m).unwrap();
        let parsed: Money = serde_json::from_str(&json).unwrap();
        assert_eq!(m, parsed);
    }

    #[test]
    fn money_serde_roundtrip_usd() {
        let m = Money {
            amount: d("99.95"),
            currency: Currency::Usd,
        };
        let json = serde_json::to_string(&m).unwrap();
        let parsed: Money = serde_json::from_str(&json).unwrap();
        assert_eq!(m, parsed);
    }

    #[test]
    fn money_serde_json_format() {
        let m = Money::gbp(d("10.50"));
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("GBP"));
        assert!(json.contains("10.50"));
    }

    // ── Currency enum ──────────────────────────────────────────────────

    #[test]
    fn currency_variants() {
        let gbp = Currency::Gbp;
        let usd = Currency::Usd;
        let eur = Currency::Eur;
        let sek = Currency::Sek;
        assert_ne!(gbp, usd);
        assert_ne!(gbp, eur);
        assert_ne!(gbp, sek);
        assert_ne!(usd, eur);
        assert_ne!(usd, sek);
        assert_ne!(eur, sek);
    }

    #[test]
    fn currency_debug_format() {
        assert_eq!(format!("{:?}", Currency::Gbp), "Gbp");
        assert_eq!(format!("{:?}", Currency::Usd), "Usd");
        assert_eq!(format!("{:?}", Currency::Eur), "Eur");
        assert_eq!(format!("{:?}", Currency::Sek), "Sek");
    }

    // ── Property-based tests ─────────────────────────────────────────

    // Property: Money addition is commutative
    #[test]
    fn addition_commutative() {
        let a = Money::gbp(d("10.50"));
        let b = Money::gbp(d("20.25"));
        assert_eq!(a.checked_add(&b).unwrap(), b.checked_add(&a).unwrap());
    }

    // Property: Money addition with zero is identity
    #[test]
    fn addition_identity() {
        let a = Money::gbp(d("42.00"));
        let zero = Money::zero(Currency::Gbp);
        assert_eq!(a.checked_add(&zero).unwrap(), a);
    }

    // Property: Display format always has 2 decimal places
    #[test]
    fn display_always_two_dp() {
        let amounts = [d("1"), d("1.5"), d("1.55"), d("1.555")];
        for amount in amounts {
            let m = Money::gbp(amount);
            let display = m.to_string();
            let dp = display.split('.').nth(1).unwrap_or("");
            assert_eq!(
                dp.len(),
                2,
                "Expected 2 decimal places for {amount}: {display}"
            );
        }
    }

    // Property: Serialization roundtrip preserves value
    #[test]
    fn serde_roundtrip_preserves_value() {
        let amounts = [d("0"), d("0.01"), d("999999.99"), d("0.1"), d("0.33")];
        for amount in amounts {
            let m = Money::gbp(amount);
            let json = serde_json::to_string(&m).unwrap();
            let parsed: Money = serde_json::from_str(&json).unwrap();
            assert_eq!(m, parsed);
        }
    }

    // Property: Different currencies never equal
    #[test]
    fn different_currencies_never_equal() {
        let gbp = Money::gbp(d("100"));
        let usd = Money::usd(d("100"));
        let eur = Money::eur(d("100"));
        let sek = Money::sek(d("100"));
        assert_ne!(gbp, usd);
        assert_ne!(gbp, eur);
        assert_ne!(gbp, sek);
        assert_ne!(usd, eur);
        assert_ne!(usd, sek);
        assert_ne!(eur, sek);
    }
}
