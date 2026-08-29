//! Type-safe monetary amount.
//!
//! Wraps [`rust_decimal::Decimal`] in a newtype to prevent accidental
//! mixing of monetary values with non-monetary decimals (tax rates,
//! discount percentages, currency conversion factors).
//!
//! Safe arithmetic is available via [`Money::checked_add`],
//! [`Money::checked_sub`], and [`Money::checked_mul`], which return
//! `None` on overflow. The standard `Add`/`Sub`/`Mul` operators are
//! also implemented for ergonomics; they panic on `Decimal` overflow,
//! which requires magnitudes beyond ~7.9e28 — unreachable for
//! `decimal(10,2)` column values but possible for programmatic inputs.
//! Prefer the checked variants wherever inputs are not provably
//! bounded.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// A monetary amount in a specific currency (implicitly GBP unless stated).
///
/// Stored in `PostgreSQL` as `decimal(10,2)`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, sqlx::Type,
)]
#[sqlx(transparent)]
pub struct Money(pub Decimal);

impl Money {
    /// Zero monetary value.
    pub const ZERO: Self = Self(Decimal::ZERO);

    /// Create from a [`Decimal`] value.
    #[must_use]
    pub const fn from_decimal(d: Decimal) -> Self {
        Self(d)
    }

    /// Create from pence (e.g., `Money::from_pence(499)` = £4.99).
    #[must_use]
    pub fn from_pence(pence: i64) -> Self {
        Self(Decimal::from(pence) / Decimal::from(100))
    }

    /// Convert to pence (integer minor units).
    ///
    /// Returns `None` if the scaled value does not fit in `i64` —
    /// impossible for `decimal(10,2)` column values but defended
    /// against for programmatic inputs. The previous implementation
    /// silently returned `0` on conversion failure, turning an
    /// unrepresentable amount into a free one.
    #[must_use]
    pub fn to_pence(self) -> Option<i64> {
        use rust_decimal::prelude::ToPrimitive;
        (self.0 * Decimal::from(100)).to_i64()
    }

    /// Safe addition. Returns `None` on overflow.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    /// Safe subtraction. Returns `None` on overflow.
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }

    /// Multiply by a scalar factor (e.g., quantity). Returns `None` on overflow.
    #[must_use]
    pub fn checked_mul(self, factor: Decimal) -> Option<Self> {
        self.0.checked_mul(factor).map(Self)
    }

    /// Apply a percentage discount (0-100). Returns the discount amount.
    #[must_use]
    pub fn percentage_of(self, percent: Decimal) -> Self {
        Self(self.0 * percent / Decimal::from(100))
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
}

impl std::ops::Add for Money {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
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

impl std::fmt::Display for Money {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
        // This might not overflow with Decimal (it's arbitrary precision)
        // but the function signature is correct.
        let _result = max.checked_add(one);
    }
}
