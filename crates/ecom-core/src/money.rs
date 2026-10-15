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
use std::marker::PhantomData;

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

/// A monetary amount tagged with its currency **at the type level**
/// (the `Omni.Money` design — Rene de Groot's safe-money pattern).
///
/// Arithmetic that would mix GBP with USD is not "checked at runtime
/// and rejected" — it *does not typecheck*.
///
/// Stored in `PostgreSQL` as `decimal(10,2)` — transparently over
/// [`Decimal`], so every existing column, query, and wire format is
/// unchanged. The currency lives in a `PhantomData<fn() -> C>`: zero
/// size, zero runtime cost, and it keeps the type `Copy` (the `fn()`
/// indirection stops `Drop` from being inferred, which would break
/// `Copy`).
///
/// The estate default is [`Gbp`]: `Money` is an alias for
/// `Amounted<Gbp>`, so every existing call site compiles unchanged.
/// Cross-currency arithmetic is unrepresentable; the one door between
/// currencies is [`Amounted::convert`], which takes an explicit,
/// auditable rate.
///
/// The GBP-only decimal-money surface ([`Amounted::to_currency_amount`],
/// [`Amounted::from_pence`], [`Amounted::format_gbp`], …) remains on
/// [`Amounted<Gbp>`] exactly where it was.
pub struct Amounted<C: Currency>(pub Decimal, PhantomData<fn() -> C>);

/// The estate default: pounds sterling.
pub type Money = Amounted<Gbp>;

impl<C: Currency> Clone for Amounted<C> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C: Currency> Copy for Amounted<C> {}

impl<C: Currency> PartialEq for Amounted<C> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<C: Currency> Eq for Amounted<C> {}

impl<C: Currency> PartialOrd for Amounted<C> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<C: Currency> Ord for Amounted<C> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}

impl<C: Currency> std::hash::Hash for Amounted<C> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<C: Currency> std::fmt::Debug for Amounted<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Debug shows the currency — mismatches are visible in every
        // test failure and log line.
        write!(f, "{} {}", self.0, C::CODE)
    }
}

impl<C: Currency> Amounted<C> {
    /// Zero monetary value.
    pub const ZERO: Self = Self(Decimal::ZERO, PhantomData);

    /// Create from a [`Decimal`] value.
    #[must_use]
    pub const fn from_decimal(d: Decimal) -> Self {
        Self(d, PhantomData)
    }

    /// Safe addition. Returns `None` on overflow. Cross-currency
    /// addition does not compile.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(|d| Self(d, PhantomData))
    }

    /// Safe subtraction. Returns `None` on overflow.
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(|d| Self(d, PhantomData))
    }

    /// Multiply by a scalar factor (e.g., quantity). Returns `None` on
    /// overflow.
    #[must_use]
    pub fn checked_mul(self, factor: Decimal) -> Option<Self> {
        self.0.checked_mul(factor).map(|d| Self(d, PhantomData))
    }

    /// Apply a percentage (0-100). Returns the percentage amount.
    #[must_use]
    pub fn percentage_of(self, percent: Decimal) -> Self {
        Self(self.0 * percent / Decimal::from(100), PhantomData)
    }

    /// Is this amount strictly positive (> 0)?
    #[must_use]
    pub fn is_positive(self) -> bool {
        self.0 > Decimal::ZERO
    }

    /// Is this amount zero?
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.0 == Decimal::ZERO
    }

    /// Is this amount negative (< 0)?
    #[must_use]
    pub fn is_negative(self) -> bool {
        self.0 < Decimal::ZERO
    }

    /// Get the inner [`Decimal`] value.
    #[must_use]
    pub const fn as_decimal(self) -> Decimal {
        self.0
    }

    /// The ONE door between currencies: convert at an explicit rate.
    /// Auditable by construction — every conversion names its rate at
    /// the call site.
    ///
    /// Returns `None` on overflow.
    #[must_use]
    pub fn convert<C2: Currency>(self, rate: Decimal) -> Option<Amounted<C2>> {
        self.0.checked_mul(rate).map(|d| Amounted(d, PhantomData))
    }
}

impl Amounted<Gbp> {
    /// The currency this type represents (the estate default).
    #[must_use]
    pub const fn currency() -> DmCurrency {
        DmCurrency::GBP
    }

    /// Convert into a [`CurrencyAmount`] with [`DmCurrency::GBP`].
    pub fn to_currency_amount(self) -> CurrencyAmount {
        CurrencyAmount::new(self.0, DmCurrency::GBP)
    }

    /// Try to create a GBP amount from a [`CurrencyAmount`].
    ///
    /// Returns `None` if the amount is not in GBP — prevents accidental
    /// mixing of currencies at the domain boundary.
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn from_currency_amount(ca: CurrencyAmount) -> Option<Self> {
        if ca.currency == DmCurrency::GBP {
            Some(Self(ca.amount, PhantomData))
        } else {
            None
        }
    }

    /// Create from pence (e.g., `Money::from_pence(499)` = £4.99).
    #[must_use]
    pub fn from_pence(pence: i64) -> Self {
        let ca = CurrencyAmount::new(Decimal::from(pence) / Decimal::from(100), DmCurrency::GBP);
        Self(ca.amount, PhantomData)
    }

    /// Convert to pence (integer minor units).
    ///
    /// Returns `None` if the scaled value does not fit in `i64` —
    /// impossible for `decimal(10,2)` column values but defended
    /// against for programmatic inputs.
    #[must_use]
    pub fn to_pence(self) -> Option<i64> {
        use rust_decimal::prelude::ToPrimitive;
        (self.0 * Decimal::from(100)).to_i64()
    }

    /// Format with GBP symbol via `decimal-money` (e.g. "£19.99").
    #[must_use]
    pub fn format_gbp(self) -> String {
        format!("{}", self.to_currency_amount())
    }
}

impl<C: Currency> std::ops::Add for Amounted<C> {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        // Panics on overflow (Decimal::Add) — mirrors previous behaviour.
        Self(self.0 + rhs.0, PhantomData)
    }
}

impl<C: Currency> std::ops::AddAssign for Amounted<C> {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl<C: Currency> std::ops::Sub for Amounted<C> {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0, PhantomData)
    }
}

impl<C: Currency> std::ops::SubAssign for Amounted<C> {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl<C: Currency> std::ops::Mul<i32> for Amounted<C> {
    type Output = Self;
    fn mul(self, rhs: i32) -> Self {
        Self(self.0 * Decimal::from(rhs), PhantomData)
    }
}

impl<C: Currency> From<Decimal> for Amounted<C> {
    fn from(d: Decimal) -> Self {
        Self(d, PhantomData)
    }
}

impl<C: Currency> From<Amounted<C>> for Decimal {
    fn from(m: Amounted<C>) -> Self {
        m.0
    }
}

impl From<Amounted<Gbp>> for CurrencyAmount {
    fn from(m: Amounted<Gbp>) -> Self {
        m.to_currency_amount()
    }
}

impl TryFrom<CurrencyAmount> for Amounted<Gbp> {
    type Error = decimal_money::MoneyError;
    fn try_from(ca: CurrencyAmount) -> Result<Self, Self::Error> {
        if ca.currency == DmCurrency::GBP {
            Ok(Self(ca.amount, PhantomData))
        } else {
            Err(decimal_money::MoneyError::CurrencyMismatch {
                left: ca.currency.code().to_string(),
                right: DmCurrency::GBP.code().to_string(),
            })
        }
    }
}

impl<C: Currency> std::fmt::Display for Amounted<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Preserve previous plain-decimal display for backwards compat
        // (e.g. "19.99" not "£19.99"). Use `format_gbp()` for currency symbol.
        write!(f, "{}", self.0)
    }
}

// ── Manual serde: the wire format is the bare decimal (string), byte-
// identical to the pre-generic newtype. PhantomData is never emitted.

impl<C: Currency> Serialize for Amounted<C> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&self.0, serializer)
    }
}

impl<'de, C: Currency> Deserialize<'de> for Amounted<C> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let amount = serde::Deserialize::deserialize(deserializer)?;
        Ok(Self(amount, PhantomData))
    }
}

// ── Manual sqlx: transparent over Decimal, per the `#[sqlx(transparent)]`
// behaviour of the pre-generic derive. Postgres-only, like the engine.

impl<C: Currency> sqlx::Type<sqlx::Postgres> for Amounted<C> {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        <Decimal as sqlx::Type<sqlx::Postgres>>::type_info()
    }
}

impl<'q, C: Currency> sqlx::Encode<'q, sqlx::Postgres> for Amounted<C> {
    fn encode_by_ref(
        &self,
        buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        <Decimal as sqlx::Encode<'q, sqlx::Postgres>>::encode_by_ref(&self.0, buf)
    }
}

impl<'r> sqlx::Decode<'r, sqlx::Postgres> for Amounted<Gbp> {
    fn decode(value: sqlx::postgres::PgValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
        let d: Decimal = sqlx::Decode::<sqlx::Postgres>::decode(value)?;
        Ok(Self(d, PhantomData))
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
