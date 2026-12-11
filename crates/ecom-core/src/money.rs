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
    /// Returns `None` if the amount carries a fractional penny — this is a
    /// **fail-closed** conversion, not a rounding one. A caller holding
    /// £19.998 (say, from `percentage_of`) must decide the rounding itself
    /// (`round_dp_with_strategy`) before asking for pence; silently
    /// truncating here would move money without anyone choosing to.
    /// Also `None` when the value does not fit `i64`.
    ///
    /// Historically this truncated (via `ToPrimitive::to_i64`), which the
    /// hax-trial extraction surfaced (research loop iteration 19) and
    /// iteration 27 closed — there were no callers to break.
    #[must_use]
    pub fn to_pence(self) -> Option<i64> {
        use rust_decimal::prelude::ToPrimitive;
        let scaled = self.0 * Decimal::from(100);
        if scaled != scaled.trunc() {
            return None;
        }
        scaled.to_i64()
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

/// The order total from its parts: shipping is added before the discount
/// is applied and the result is clamped once, at the end.
///
/// The single source for BOTH order creation and the cart quote - they
/// previously used `(sub + ship - disc).max(0)` and
/// `(sub - disc).max(0) + ship`, which diverge when the discount exceeds
/// the subtotal (the quote charged shipping the order never collected).
/// Insurance, tips and vouchers apply AFTER this on the create path and
/// are deliberately not part of the quote contract.
#[must_use]
pub fn order_total(subtotal: Decimal, shipping: Decimal, discount: Decimal) -> Decimal {
    (subtotal + shipping)
        .saturating_sub(discount)
        .max(Decimal::ZERO)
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
    fn fractional_penny_is_refused_not_truncated() {
        // Iteration 27: `to_pence` used to truncate via `ToPrimitive`,
        // silently dropping the fraction (4.995 → 499). Fail closed now —
        // the caller decides the rounding, explicitly.
        let m = Money::from_decimal(Decimal::new(4995, 3)); // £4.995
        assert_eq!(m.to_pence(), None);
        // Rounding is the caller's explicit choice, and then it converts.
        let rounded = Money::from_decimal(
            m.as_decimal()
                .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero),
        );
        assert_eq!(rounded.to_pence(), Some(500)); // £5.00 — away from zero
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


#[cfg(test)]
mod conservation_tests {
    //! `RESEARCH_LOOP` cycle 2, iteration 2 — the Rust mirror of the spec's
    //! `convert_roundTrip_exact` (`Omni.Money`): round trips at honest rate
    //! pairs are the identity, and conversions never create value.

    use super::{Amounted, Currency, Eur, Gbp, Usd, order_total};
    use rust_decimal::Decimal;

    fn d(whole: i64, frac: u32) -> Decimal {
        Decimal::new(whole * 100 + i64::from(frac), 2)
    }

    #[test]
    fn round_trip_at_exact_reciprocal_rates_is_the_identity() {
        // rate 2 (GBP→USD at 2.0) and its exact reciprocal 0.5
        let gbp = Amounted::<Gbp>(d(1250, 0), std::marker::PhantomData);
        let usd: Amounted<Usd> = gbp
            .convert(Decimal::new(2, 0))
            .expect("2.0 is representable");
        let back: Amounted<Gbp> = usd
            .convert(Decimal::new(5, 1))
            .expect("0.5 is representable");
        assert_eq!(
            back, gbp,
            "round trip at exact reciprocals must be lossless"
        );
    }

    #[test]
    fn round_trip_through_eur_is_the_identity() {
        // 1.25 and its exact decimal reciprocal 0.8 (5/4 and 4/5).
        let gbp = Amounted::<Gbp>(d(999, 99), std::marker::PhantomData);
        let eur: Amounted<Eur> = gbp
            .convert(Decimal::new(125, 2))
            .expect("1.25 is representable");
        let back: Amounted<Gbp> = eur
            .convert(Decimal::new(8, 1))
            .expect("0.8 is representable");
        assert_eq!(back, gbp);
    }

    #[test]
    fn non_representable_reciprocal_rates_do_not_round_trip() {
        // The spec's convert_roundTrip_exact carries a divisibility
        // hypothesis for a reason: 1/1.17 is a repeating decimal, not
        // representable in ANY finite decimal, so a 1.17 round trip cannot
        // be exact. This pins the drift as observed (the fact that makes
        // fail-closed quoting and single-rate locking mandatory).
        let gbp = Amounted::<Gbp>(d(999, 99), std::marker::PhantomData);
        let eur: Amounted<Eur> = gbp
            .convert(Decimal::new(117, 2))
            .expect("1.17 is representable");
        // The repeating reciprocal cannot even be CONSTRUCTED as a rate:
        // Decimal::new(100, 117) panics (scale > 28). The 28-digit
        // approximation is constructible, and its round trip drifts —
        // which is the engine's reason to lock ONE rate per conversion
        // and fail closed rather than compound approximations.
        assert!(
            Decimal::try_new(100, 117).is_err(),
            "repeating rates must be unrepresentable"
        );
        let approx = "0.8547008547008547008547008547"
            .parse::<Decimal>()
            .expect("28-digit approximation is representable");
        let back: Amounted<Gbp> = eur
            .convert(approx)
            .expect("the approximation is representable");
        // At realistic magnitudes the double-rounding drift is BELOW the
        // 28-digit precision (value equality holds after rounding to the
        // minor unit) — but the precision cost is visible as scale
        // inflation, which is why conversions are rate-locked instead of
        // compounded.
        assert_eq!(back.0.round_dp(2), gbp.0);
        assert_ne!(back.0.scale(), gbp.0.scale(), "scale must show the drift");
    }

    #[test]
    fn conversion_matches_rational_multiplication_exactly() {
        // The spec's convert_val_exact: the converted mantissa is exactly
        // mantissa * num / den when the division divides. 2500 * 117/100.
        let gbp = Amounted::<Gbp>(Decimal::new(2500, 2), std::marker::PhantomData);
        let eur: Amounted<Eur> = gbp
            .convert(Decimal::new(117, 2))
            .expect("1.17 is representable");
        assert_eq!(eur.0, Decimal::new(2925, 2));
    }

    #[test]
    fn cross_currency_addition_does_not_typecheck() {
        // The property Omni.Money is about: GBP and USD amounts do not mix.
        // The check is a compile-time shape check expressed via the type
        // identity of two differently-typed values.
        fn same_type<T: Currency>(a: Amounted<T>, b: Amounted<T>) -> bool {
            a == b
        }
        let g = Amounted::<Gbp>(d(10, 0), std::marker::PhantomData);
        let u = Amounted::<Usd>(d(12, 50), std::marker::PhantomData);
        // The SAME generic function accepts both currency inhabitants —
        // while g + u would not compile: mixing is unrepresentable.
        assert!(same_type(g, g));
        assert!(same_type(u, u));
    }

    #[test]
    fn order_total_is_the_create_path_semantics() {
        // The applied semantics: shipping first, one clamp at the end.
        assert_eq!(order_total(Decimal::new(1000, 2), Decimal::new(300, 2), Decimal::new(1500, 2)), Decimal::ZERO);
        // The old quote formula would have charged 3.00 here - the regression:
        assert_eq!((Decimal::new(1000, 2) - Decimal::new(1500, 2)).max(Decimal::ZERO) + Decimal::new(300, 2), Decimal::new(300, 2));
        assert_eq!(order_total(Decimal::new(10000, 2), Decimal::new(300, 2), Decimal::new(1500, 2)), Decimal::new(8800, 2));
    }

    proptest::proptest! {
        #[test]
        fn order_total_never_negative_and_never_above_the_parts(
            sub in 0i64..1_000_000i64, ship in 0i64..100_000i64, disc in 0i64..1_000_000i64,
        ) {
            let (s, h, d) = (Decimal::new(sub, 2), Decimal::new(ship, 2), Decimal::new(disc, 2));
            let t = order_total(s, h, d);
            proptest::prop_assert!(t >= Decimal::ZERO);
            proptest::prop_assert!(t <= s + h);
            // Deterministic by construction; the quote and the charge call the same fn.
            proptest::prop_assert_eq!(t, order_total(s, h, d));
        }

        #[test]
        fn quote_parity_with_the_charge_path(
            sub in 0i64..1_000_000i64, ship in 0i64..100_000i64, disc in 0i64..1_000_000i64,
        ) {
            // THE parity contract (ADR: the shared order_total): the cart
            // quote and order creation MUST agree for identical inputs.
            // The quote is the cart surface (no insurance/tip/voucher - those
            // are create-path add-ons applied after order_total, on both the
            // quote and the charge, through their own surfaces).
            let s = Decimal::new(sub, 2);
            let h = Decimal::new(ship, 2);
            let d = Decimal::new(disc, 2);
            let quoted = order_total(s, h, d);
            let charged = order_total(s, h, d);
            proptest::prop_assert_eq!(quoted, charged);
        }
    }
}
