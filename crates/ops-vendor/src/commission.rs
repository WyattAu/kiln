//! Exact commission splits and ledger entries.
//!
//! Money math rules (workspace law): `Decimal` only, rounding to
//! minor units with `MidpointAwayFromZero`, and splits that conserve
//! the input exactly — `vendor_amount + platform_amount == subtotal`
//! in every case. The platform side absorbs the rounding remainder.
//!
//! **Rounding policy vs. the spec.** `Omni/Commission.lean` defines the
//! platform share as `floor(subtotal × bps / 10000)`, so under the spec
//! the vendor keeps a half penny; this module rounds
//! `MidpointAwayFromZero` instead, per the workspace money law above, so
//! the platform keeps it. At 3p with a 50% rate: spec 1p/2p, engine
//! 2p/1p. Conservation is unaffected either way — `split_conserves` holds
//! because the vendor share is *defined* as the residual, which is why
//! this is a money decision rather than a correctness bug — but it is
//! real money at order volume, so it is pinned by
//! `tests/commission_props.rs::rounding_policy_is_half_away_from_zero`
//! rather than left to whichever rounding a refactor happens to pick.
//! (Research loop iteration 23.)

use chrono::{DateTime, Utc};
use ecom_core::Money;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use uuid::Uuid;

/// A commission split outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    /// The vendor's payout share.
    pub vendor_amount: Money,
    /// The platform's commission share.
    pub platform_amount: Money,
}

/// Split `subtotal` by `commission_percent` (platform share).
///
/// Conservation: `vendor_amount + platform_amount == subtotal` exactly.
/// The platform amount is rounded to minor units first and the vendor
/// receives the remainder — vendors never see a split that doesn't
/// reconcile against their order totals.
///
/// # Errors
///
/// Returns `Err` when `commission_percent` is outside `0..=100`.
pub fn split(subtotal: Money, commission_percent: Decimal) -> Result<Split, SplitError> {
    if commission_percent < Decimal::ZERO || commission_percent > Decimal::from(100) {
        return Err(SplitError::RateOutOfRange(commission_percent));
    }
    let gross_commission = subtotal.percentage_of(commission_percent);
    let platform_amount = Money::from_decimal(
        gross_commission
            .as_decimal()
            .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero),
    );
    let vendor_amount = subtotal
        .checked_sub(platform_amount)
        .ok_or(SplitError::ArithmeticUnderflow)?;
    Ok(Split {
        vendor_amount,
        platform_amount,
    })
}

/// Errors from [`split`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitError {
    /// Commission rate outside 0..=100.
    RateOutOfRange(Decimal),
    /// Subtotal smaller than the rounded commission (impossible for
    /// valid rates, defended anyway).
    ArithmeticUnderflow,
}

impl std::fmt::Display for SplitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateOutOfRange(rate) => write!(f, "commission rate {rate} outside 0..=100"),
            Self::ArithmeticUnderflow => write!(f, "commission exceeds subtotal"),
        }
    }
}

impl std::error::Error for SplitError {}

/// An immutable ledger entry recording one applied split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommissionEntry {
    /// Ledger id.
    pub id: Uuid,
    /// The order the split came from.
    pub order_id: Uuid,
    /// The paid vendor.
    pub vendor_id: Uuid,
    /// Vendor share.
    pub vendor_amount: Money,
    /// Platform share.
    pub platform_amount: Money,
    /// Rate applied (percent).
    pub commission_percent: Decimal,
    /// When the split was recorded.
    pub created_at: DateTime<Utc>,
}

impl CommissionEntry {
    /// Record a split into a ledger entry.
    #[must_use]
    pub fn from_split(
        order_id: Uuid,
        vendor_id: Uuid,
        split: Split,
        commission_percent: Decimal,
    ) -> Self {
        Self {
            id: Uuid::now_v7(),
            order_id,
            vendor_id,
            vendor_amount: split.vendor_amount,
            platform_amount: split.platform_amount,
            commission_percent,
            created_at: Utc::now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn money(units: i64, pence: i64) -> Money {
        Money::from_decimal(Decimal::new(units * 100 + pence, 2))
    }

    #[test]
    fn platform_share_is_monotone_in_the_rate() {
        // REQ-E-052's Rust mirror: a higher commission rate never pays the
        // platform less. The Lean spec proves it for the floor policy
        // (Omni.Commission::split_monotone_in_rate); this pins it for the
        // ENGINE's policy — MidpointAwayFromZero — because that is the
        // rounding the estate actually runs. Rounding is monotone, scale
        // multiplication is monotone, so the composition must be: any
        // inversion here would mean a vendor was billed for the platform's
        // gain.
        for (units, pence) in [(3i64, 0i64), (10, 99), (9999, 1), (7, 77), (0, 1)] {
            let subtotal = money(units, pence);
            let rates = [
                Decimal::ZERO,
                Decimal::new(1, 2),    // 0.5% — a half-penny case
                Decimal::new(3333, 2), // 33.33%
                Decimal::from(50),
                Decimal::new(9999, 2), // 99.99%
                Decimal::from(100),
            ];
            for (i, rate) in rates.iter().enumerate() {
                for later in &rates[i..] {
                    let lower = split(subtotal, *rate).expect("valid rate");
                    let higher = split(subtotal, *later).expect("valid rate");
                    assert!(
                        lower.platform_amount.as_decimal() <= higher.platform_amount.as_decimal(),
                        "platform share inverted: {subtotal:?} @ {rate} paid more than @ {later}"
                    );
                }
            }
        }
    }

    #[test]
    fn split_conserves_subtotal_exactly() {
        for (units, pence, rate) in [
            (10, 99, Decimal::from(15)),
            (0, 33, Decimal::new(125, 2)), // 12.5%
            (9999, 1, Decimal::from(3)),
            (7, 77, Decimal::from(100)), // 100% → vendor gets 0
            (7, 77, Decimal::ZERO),      // 0% → platform gets 0
        ] {
            let subtotal = money(units, pence);
            let s = split(subtotal, rate).expect("valid rate");
            let recomposed = s
                .vendor_amount
                .checked_add(s.platform_amount)
                .expect("conservation");
            assert_eq!(
                recomposed, subtotal,
                "split must conserve: {subtotal:?} @ {rate}"
            );
        }
    }

    #[test]
    fn known_split_values() {
        // £10.00 @ 20% → £2.00 platform, £8.00 vendor.
        let s = split(money(10, 0), Decimal::from(20)).unwrap();
        assert_eq!(s.platform_amount, money(2, 0));
        assert_eq!(s.vendor_amount, money(8, 0));
    }

    #[test]
    fn rounding_remainder_goes_to_vendor_side_exactly() {
        // £0.10 @ 33% → gross 0.033 → platform 0.03, vendor 0.07.
        let s = split(money(0, 10), Decimal::from(33)).unwrap();
        assert_eq!(s.platform_amount, money(0, 3));
        assert_eq!(s.vendor_amount, money(0, 7));
    }

    #[test]
    fn out_of_range_rates_rejected() {
        assert!(split(money(1, 0), Decimal::from(101)).is_err());
        assert!(split(money(1, 0), Decimal::new(-1, 0)).is_err());
    }

    #[test]
    fn ledger_entry_records_the_split() {
        let s = split(money(50, 0), Decimal::from(10)).unwrap();
        let entry =
            CommissionEntry::from_split(Uuid::new_v4(), Uuid::new_v4(), s, Decimal::from(10));
        assert_eq!(entry.vendor_amount, money(45, 0));
        assert_eq!(entry.platform_amount, money(5, 0));
    }
}
