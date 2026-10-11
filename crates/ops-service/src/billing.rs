//! Billing policy: deposit-and-balance vs pay-on-completion.
//!
//! Which terms apply is a **runtime, admin-set choice** (the
//! `billing_policies` table), not a compiled-in decision — a trade
//! business takes deposits on some jobs and invoices on completion for
//! others. Payment itself moves through the existing
//! `payment_pipeline::confirm_payment`, once per collection point: a
//! deposit is simply the first confirmation and the balance the second,
//! both idempotent. No shared payment-enum churn.
//!
//! Conservation discipline mirrors `ops-vendor::commission`: the
//! deposit is computed and rounded to minor units first, and the
//! balance is derived by exact subtraction, so
//! `deposit_due + balance_due == total` always reconciles.

use ecom_core::Money;
use rust_decimal::{Decimal, RoundingStrategy};

/// When money is collected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BillingTerms {
    /// A percentage deposit when the job is booked, balance on
    /// completion.
    DepositBalance,
    /// The full amount is invoiced when the work is done.
    OnCompletion,
}

impl BillingTerms {
    /// The terms as stored in the `billing_policies.terms` column (and
    /// the SQL CHECK set — kept in lockstep by a test).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DepositBalance => "deposit_balance",
            Self::OnCompletion => "on_completion",
        }
    }
}

/// Which money-collection point of a job is being operated on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BillingStage {
    /// Collected at booking.
    Deposit,
    /// Collected on completion.
    Balance,
}

impl BillingStage {
    /// The stage as stored in the `jobs.<stage>_order_id` /
    /// `<stage>_paid_at` column prefixes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deposit => "deposit",
            Self::Balance => "balance",
        }
    }
}

/// An admin-configured billing policy (one row of `billing_policies`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BillingPolicy {
    /// Human reference, e.g. "standard 30% deposit".
    pub name: String,
    /// When money is collected.
    pub terms: BillingTerms,
    /// Deposit percentage (`0..=100`). Ignored by [`BillingTerms::OnCompletion`]
    /// schedules but still validated, mirroring the column CHECK.
    pub deposit_pct: Decimal,
}

/// Errors from billing schedule computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingError {
    /// Deposit percentage outside `0..=100`.
    RateOutOfRange(Decimal),
    /// Balance derivation underflowed (impossible for valid rates,
    /// defended anyway — the split discipline).
    ArithmeticUnderflow,
}

impl BillingPolicy {
    /// Validate the policy against the same bounds the schema CHECK
    /// enforces. Fail fast at composition time, not at invoice time.
    ///
    /// # Errors
    ///
    /// [`BillingError::RateOutOfRange`] when `deposit_pct` is outside
    /// `0..=100`.
    pub fn validate(&self) -> Result<(), BillingError> {
        if self.deposit_pct < Decimal::ZERO || self.deposit_pct > Decimal::from(100) {
            return Err(BillingError::RateOutOfRange(self.deposit_pct));
        }
        Ok(())
    }
}

/// The two money collection points for a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaymentSchedule {
    /// Collected at booking (zero for pay-on-completion).
    pub deposit_due: Money,
    /// Collected on completion; with the deposit, always sums to the
    /// total exactly.
    pub balance_due: Money,
}

/// Split a job total into its deposit and balance under `policy`.
///
/// The deposit is `total × pct` rounded to minor units
/// (`MidpointAwayFromZero`); the balance is whatever remains, so the
/// two always reconcile to the total exactly.
///
/// # Errors
///
/// [`BillingError::RateOutOfRange`] for invalid policies;
/// [`BillingError::ArithmeticUnderflow`] defensively on overflow.
pub fn payment_schedule(
    total: Money,
    policy: &BillingPolicy,
) -> Result<PaymentSchedule, BillingError> {
    policy.validate()?;
    if policy.terms == BillingTerms::OnCompletion || policy.deposit_pct.is_zero() {
        return Ok(PaymentSchedule {
            deposit_due: Money::from_decimal(Decimal::ZERO),
            balance_due: total,
        });
    }
    let raw_deposit = total.percentage_of(policy.deposit_pct);
    let deposit_due = Money::from_decimal(
        raw_deposit
            .as_decimal()
            .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero),
    );
    let balance_due = total
        .checked_sub(deposit_due)
        .ok_or(BillingError::ArithmeticUnderflow)?;
    Ok(PaymentSchedule {
        deposit_due,
        balance_due,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn money(units: &str) -> Money {
        Money::from_decimal(units.parse().expect("valid decimal"))
    }

    fn policy(terms: BillingTerms, pct: &str) -> BillingPolicy {
        BillingPolicy {
            name: "test".into(),
            terms,
            deposit_pct: pct.parse().expect("valid decimal"),
        }
    }

    #[test]
    fn terms_strings_match_the_sql_check_set() {
        let mut wire = [
            BillingTerms::DepositBalance.as_str(),
            BillingTerms::OnCompletion.as_str(),
        ];
        wire.sort_unstable();
        assert_eq!(wire, ["deposit_balance", "on_completion"]);
    }

    #[test]
    fn policy_bounds_match_the_schema_check() {
        assert!(policy(BillingTerms::DepositBalance, "0").validate().is_ok());
        assert!(
            policy(BillingTerms::DepositBalance, "100")
                .validate()
                .is_ok()
        );
        assert_eq!(
            policy(BillingTerms::DepositBalance, "-0.01").validate(),
            Err(BillingError::RateOutOfRange(dec("-0.01")))
        );
        assert_eq!(
            policy(BillingTerms::DepositBalance, "100.01").validate(),
            Err(BillingError::RateOutOfRange(dec("100.01")))
        );
    }

    #[test]
    fn deposit_balance_conserves_exactly() {
        // Odd percentages on odd totals must still reconcile to the
        // total exactly — deposit is rounded, balance absorbs the rest.
        for (total, pct, want_deposit) in [
            ("999.99", "33.33", "333.30"), // 333.296667 → 333.30
            ("1.00", "12.5", "0.13"),      // 0.125 → 0.13 (away from zero)
            ("875.45", "30", "262.64"),    // 262.635 → 262.64
            ("250.00", "10", "25.00"),
        ] {
            let schedule =
                payment_schedule(money(total), &policy(BillingTerms::DepositBalance, pct))
                    .expect("valid policy");
            assert_eq!(
                schedule.deposit_due,
                money(want_deposit),
                "total {total} pct {pct}"
            );
            let reconciled = schedule
                .deposit_due
                .checked_add(schedule.balance_due)
                .expect("conservation");
            assert_eq!(reconciled, money(total), "total {total} pct {pct}");
        }
    }

    #[test]
    fn on_completion_takes_no_deposit() {
        let schedule =
            payment_schedule(money("1200.00"), &policy(BillingTerms::OnCompletion, "30")).unwrap();
        assert!(schedule.deposit_due.is_zero());
        assert_eq!(schedule.balance_due, money("1200.00"));
    }

    #[test]
    fn zero_percent_deposit_degenerates_to_on_completion() {
        let schedule =
            payment_schedule(money("500.00"), &policy(BillingTerms::DepositBalance, "0")).unwrap();
        assert!(schedule.deposit_due.is_zero());
        assert_eq!(schedule.balance_due, money("500.00"));
    }

    #[test]
    fn hundred_percent_deposit_leaves_no_balance() {
        let schedule = payment_schedule(
            money("500.00"),
            &policy(BillingTerms::DepositBalance, "100"),
        )
        .unwrap();
        assert_eq!(schedule.deposit_due, money("500.00"));
        assert!(schedule.balance_due.is_zero());
    }

    fn dec(v: &str) -> Decimal {
        v.parse().expect("valid decimal")
    }
}
