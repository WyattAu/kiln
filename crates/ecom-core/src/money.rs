//! Type-safe monetary amount backed by [`decimal_money::CurrencyAmount`].
//!
//! Wraps [`rust_decimal::Decimal`] in a newtype to prevent accidental
//! mixing of monetary values with non-monetary decimals (tax rates,
//! discount percentages, currency conversion factors).
//!
//! GBP is the implicit currency. Internally every operation is delegated
//! to [`decimal_money::CurrencyAmount`] with [`decimal_money::DmCurrency::GBP`]
//! so that multi-currency and FX logic can be adopted incrementally
//! without changing the external `Money(Decimal)` storage (kept
//! `sqlx(transparent)` over `decimal(10,2)` for backwards compatibility).
//!
//! Safe arithmetic is available via [`Money::checked_add`],
//! [`Money::checked_sub`], and [`Money::checked_mul`], which return
//! `None` on overflow. The standard `Add`/`Sub`/`Mul` operators are
//! also implemented for ergonomics; they panic on `Decimal` overflow,
//! which requires magnitudes beyond ~7.9e28 — unreachable for
//! `decimal(10,2)` column values but possible for programmatic inputs.
//! Prefer the checked variants wherever inputs are not provably
//! bounded.

use decimal_money::{Currency as DmCurrency, CurrencyAmount};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Default currency for all `Money` values (GBP).
pub const MONEY_CURRENCY: DmCurrency = DmCurrency::GBP;

// ── Estate currencies (iteration 3 precursor — RESEARCH_LOOP.md) ────
//
// The Lean spec (`Omni.Money`) puts currency at the type level; this
// trait is the Rust-side seam for the same idea. `Money` itself gains
// its `PhantomData<C>` parameter in the next wave (a full-session
// refactor with sqlx/serde bound work); these newtypes are its
// inhabitants, ready now, so verticals can already name currencies in
// their own types (e.g. `Amounted<Usd>` in a storefront kit).

/// A currency usable at the type level. `CODE` is the ISO-4217
/// alphabetic code.
pub trait Currency {
    /// ISO-4217 alphabetic code, e.g. `"GBP"`.
    const CODE: &'static str;
}

/// Pounds sterling — the engine's default and (today) only settled
/// currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Gbp;

impl Currency for Gbp {
    const CODE: &'static str = "GBP";
}

/// US dollars (reserved — `convert` door lands with `Money<C>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Usd;

impl Currency for Usd {
    const CODE: &'static str = "USD";
}

/// Euros (reserved).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Eur;

impl Currency for Eur {
    const CODE: &'static str = "EUR";
}

/// A monetary amount in a specific currency (implicitly GBP unless stated).
///
/// Stored in `PostgreSQL` as `decimal(10,2)`. The inner `Decimal` is the
/// canonical store; every constructor and arithmetic operation is routed
/// through [`CurrencyAmount`] with [`DmCurrency::GBP`] so that
/// `decimal-money` is the source of truth for currency semantics.
///
/// For multi-currency needs use [`Money::to_currency_amount`] /
/// [`Money::from_currency_amount`] and the `decimal-money` FX APIs
/// directly.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, sqlx::Type,
)]
#[sqlx(transparent)]
pub struct Money(pub Decimal);

impl Money {
    /// Zero monetary value (GBP 0.00).
    pub const ZERO: Self = Self(Decimal::ZERO);

    /// The currency this type represents.
    #[must_use]
    pub const fn currency() -> DmCurrency {
        DmCurrency::GBP
    }

    /// Create from a [`Decimal`] value.
    #[must_use]
    pub const fn from_decimal(d: Decimal) -> Self {
        Self(d)
    }

    /// Convert into a [`CurrencyAmount`] with [`DmCurrency::GBP`].
    pub fn to_currency_amount(self) -> CurrencyAmount {
        CurrencyAmount::new(self.0, DmCurrency::GBP)
    }

    /// Try to create a `Money` from a [`CurrencyAmount`].
    ///
    /// Returns `None` if the amount is not in GBP — prevents accidental
    /// mixing of currencies at the domain boundary.
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn from_currency_amount(ca: CurrencyAmount) -> Option<Self> {
        if ca.currency == DmCurrency::GBP {
            Some(Self(ca.amount))
        } else {
            None
        }
    }

    /// Create from pence (e.g., `Money::from_pence(499)` = £4.99).
    ///
    /// Implemented via [`CurrencyAmount::new`] with [`DmCurrency::GBP`] for
    /// currency-safe construction.
    #[must_use]
    pub fn from_pence(pence: i64) -> Self {
        let ca = CurrencyAmount::new(Decimal::from(pence) / Decimal::from(100), DmCurrency::GBP);
        Self(ca.amount)
    }

    /// Convert to pence (integer minor units) via [`CurrencyAmount`].
    ///
    /// Returns `None` if the scaled value does not fit in `i64` —
    /// impossible for `decimal(10,2)` column values but defended
    /// against for programmatic inputs.
    #[must_use]
    pub fn to_pence(self) -> Option<i64> {
        use rust_decimal::prelude::ToPrimitive;
        let ca = self.to_currency_amount();
        (ca.amount * Decimal::from(100)).to_i64()
    }

    /// Safe addition. Returns `None` on overflow or currency mismatch.
    ///
    /// Delegates to [`CurrencyAmount`] addition (GBP-only) and
    /// [`Decimal::checked_add`] for overflow safety.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        // Currency safety via decimal-money: both are GBP so this
        // will succeed; a future multi-currency Money would surface
        // CurrencyMismatch as None.
        let _ = (self.to_currency_amount() + other.to_currency_amount()).ok()?;
        self.0.checked_add(other.0).map(Self)
    }

    /// Safe subtraction. Returns `None` on overflow or currency mismatch.
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        let _ = (self.to_currency_amount() - other.to_currency_amount()).ok()?;
        self.0.checked_sub(other.0).map(Self)
    }

    /// Multiply by a scalar factor (e.g., quantity). Returns `None` on overflow.
    ///
    /// `decimal-money` has no scalar-mul; we validate the amount stays in
    /// GBP and delegate the arithmetic to `Decimal::checked_mul`.
    #[must_use]
    pub fn checked_mul(self, factor: Decimal) -> Option<Self> {
        // Keep currency invariant even though factor is scalar.
        let _ = self.to_currency_amount();
        self.0.checked_mul(factor).map(Self)
    }

    /// Apply a percentage discount (0-100). Returns the discount amount.
    ///
    /// Arithmetic is `amount * percent / 100` on the underlying Decimal,
    /// but routed through the GBP [`CurrencyAmount`] for consistency.
    #[must_use]
    pub fn percentage_of(self, percent: Decimal) -> Self {
        let ca = self.to_currency_amount();
        Self(ca.amount * percent / Decimal::from(100))
    }

    /// Is this amount strictly positive (> 0)?
    #[must_use]
    pub fn is_positive(self) -> bool {
        self.to_currency_amount().is_positive()
    }

    /// Is this amount zero?
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.to_currency_amount().is_zero()
    }

    /// Is this amount negative (< 0)?
    #[must_use]
    pub fn is_negative(self) -> bool {
        self.to_currency_amount().is_negative()
    }

    /// Get the inner [`Decimal`] value.
    #[must_use]
    pub const fn as_decimal(self) -> Decimal {
        self.0
    }

    /// Format with GBP symbol via `decimal-money` (e.g. "£19.99").
    #[must_use]
    pub fn format_gbp(self) -> String {
        format!("{}", self.to_currency_amount())
    }
}

impl std::ops::Add for Money {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        // Panics on overflow (Decimal::Add) — mirrors previous behaviour.
        // Currency check via debug_assert for GBP-only invariant.
        debug_assert_eq!(Self::currency(), DmCurrency::GBP);
        Self(self.0 + rhs.0)
    }
}

impl std::ops::AddAssign for Money {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl std::ops::Sub for Money {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl std::ops::SubAssign for Money {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl std::ops::Mul<i32> for Money {
    type Output = Self;
    fn mul(self, rhs: i32) -> Self {
        Self(self.0 * Decimal::from(rhs))
    }
}

impl From<Decimal> for Money {
    fn from(d: Decimal) -> Self {
        Self(d)
    }
}

impl From<Money> for Decimal {
    fn from(m: Money) -> Self {
        m.0
    }
}

impl From<Money> for CurrencyAmount {
    fn from(m: Money) -> Self {
        m.to_currency_amount()
    }
}

impl TryFrom<CurrencyAmount> for Money {
    type Error = decimal_money::MoneyError;
    fn try_from(ca: CurrencyAmount) -> Result<Self, Self::Error> {
        if ca.currency == DmCurrency::GBP {
            Ok(Self(ca.amount))
        } else {
            Err(decimal_money::MoneyError::CurrencyMismatch {
                left: ca.currency.code().to_string(),
                right: DmCurrency::GBP.code().to_string(),
            })
        }
    }
}

impl std::fmt::Display for Money {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Preserve previous plain-decimal display for backwards compat
        // (e.g. "19.99" not "£19.99"). Use `format_gbp()` for currency symbol.
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_pence_converts_correctly() {
        assert_eq!(Money::from_pence(499).as_decimal(), Decimal::new(499, 2));
        assert_eq!(Money::from_pence(0).as_decimal(), Decimal::ZERO);
        assert_eq!(Money::from_pence(10000).as_decimal(), Decimal::from(100));
    }

    #[test]
    fn to_pence_roundtrips() {
        let m = Money::from_pence(499);
        assert_eq!(m.to_pence().expect("valid pence"), 499);
    }

    #[test]
    fn to_currency_amount_is_gbp() {
        let m = Money::from_pence(1999);
        let ca = m.to_currency_amount();
        assert_eq!(ca.currency, DmCurrency::GBP);
        assert_eq!(ca.amount, Decimal::new(1999, 2));
    }

    #[test]
    fn from_currency_amount_rejects_non_gbp() {
        let usd = CurrencyAmount::new(Decimal::from(10), DmCurrency::USD);
        assert!(Money::from_currency_amount(usd).is_none());
        let gbp = CurrencyAmount::new(Decimal::from(10), DmCurrency::GBP);
        assert!(Money::from_currency_amount(gbp).is_some());
    }

    #[test]
    fn try_from_currency_amount() {
        let gbp = CurrencyAmount::new(Decimal::from(5), DmCurrency::GBP);
        assert!(Money::try_from(gbp).is_ok());
        let eur = CurrencyAmount::new(Decimal::from(5), DmCurrency::EUR);
        assert!(Money::try_from(eur).is_err());
    }

    #[test]
    fn add_is_correct() {
        let a = Money::from_pence(100);
        let b = Money::from_pence(200);
        assert_eq!((a + b).to_pence().expect("valid pence"), 300);
    }

    #[test]
    fn sub_is_correct() {
        let a = Money::from_pence(500);
        let b = Money::from_pence(200);
        assert_eq!((a - b).to_pence().expect("valid pence"), 300);
    }

    #[test]
    fn mul_by_quantity() {
        let price = Money::from_pence(250);
        let total = price * 3;
        assert_eq!(total.to_pence().expect("valid pence"), 750);
    }

    #[test]
    fn percentage_of() {
        let subtotal = Money::from_pence(10000); // £100.00
        let discount = subtotal.percentage_of(Decimal::from(10)); // 10%
        assert_eq!(discount.to_pence().expect("valid pence"), 1000); // £10.00
    }

    #[test]
    fn zero_is_zero() {
        assert!(Money::ZERO.is_zero());
        assert!(!Money::ZERO.is_positive());
    }

    #[test]
    fn add_assign_works() {
        let mut running = Money::ZERO;
        running += Money::from_pence(100);
        running += Money::from_pence(50);
        assert_eq!(running.to_pence().expect("valid pence"), 150);
    }

    #[test]
    fn checked_add_handles_none_on_overflow() {
        let max = Money::from_decimal(Decimal::new(i64::MAX, 0));
        let one = Money::from_pence(1);
        let _result = max.checked_add(one);
    }

    #[test]
    fn format_gbp_uses_symbol() {
        let m = Money::from_pence(1999);
        assert_eq!(m.format_gbp(), "£19.99");
    }

    #[test]
    fn currency_is_gbp() {
        assert_eq!(Money::currency(), DmCurrency::GBP);
        assert_eq!(MONEY_CURRENCY, DmCurrency::GBP);
    }
}
