//! Landed-cost calculator + quote/actual variance (K2).
//!
//! Deterministic, single-currency (minor units), no floats. A quote is
//! reconciled against actuals after every real invoice; variance beyond
//! tolerance flags the SKU for review (target <=2%, KPI).
//!
//! The golden test is the worked LED-desk-lamp example from the Keel
//! plan (Section 7.2): FOB $6.20/unit x 1,000 + LCL freight + 0.4%
//! insurance + 4.7% UK duty + brokerage + haulage -> ~$7,291 total,
//! ~$7.29/unit, ~+17.6% over FOB.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use keel_schedules::ScheduleGraph;

/// Cost inputs for one landed-cost computation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostInput {
    /// HS code (dot-separated; the schedule graph prefixes into it).
    pub hs_code: String,
    /// ISO origin country code (e.g. `CN`).
    pub origin: String,
    /// Units in the order (drives per-unit splits).
    pub units: u64,
    /// Factory invoice per unit, minor units.
    pub unit_fob_minor: u64,
    /// Ocean/air freight + origin charges, minor units (whole shipment).
    pub freight_minor: u64,
    /// Insurance in basis points of CIF (goods + freight).
    pub insurance_bp: i64,
    /// Customs entry + brokerage, minor units.
    pub brokerage_minor: u64,
    /// Destination haulage to the warehouse, minor units.
    pub haulage_minor: u64,
    /// Quote date (drives schedule resolution).
    pub on_date: NaiveDate,
}

/// The full per-shipment breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostBreakdown {
    /// Factory invoice total (units x unit FOB).
    pub goods_minor: u64,
    /// Schedule-resolved import duty.
    pub duty_minor: u64,
    /// Freight + origin charges.
    pub freight_minor: u64,
    /// Insurance at basis points of CIF.
    pub insurance_minor: u64,
    /// Customs entry + brokerage.
    pub brokerage_minor: u64,
    /// Destination haulage.
    pub haulage_minor: u64,
    /// Sum of all components.
    pub total_minor: u64,
    /// Total divided by units (floored).
    pub per_unit_minor: u64,
    /// Total landed cost as basis points over the factory invoice
    /// (the worked example lands at ~1,760 bp = +17.6%).
    pub markup_over_fob_bp: u64,
    /// The duty rate the schedule graph resolved (base + additive).
    pub duty_rate_bp: i64,
    /// Label of the winning schedule entry.
    pub schedule_label: String,
}

/// Compute the landed-cost breakdown.
///
/// Insurance is basis points of CIF (goods + freight). Duty resolves
/// from the schedule graph; `None` when no schedule entry matches.
#[must_use]
pub fn calculate(
    input: &LandedCostInput,
    schedules: &ScheduleGraph,
) -> Option<LandedCostBreakdown> {
    if input.units == 0 {
        return None;
    }
    let goods_minor = input.units.checked_mul(input.unit_fob_minor)?;
    let duty_rate = schedules.resolve(&input.hs_code, &input.origin, input.on_date)?;
    let duty_minor = keel_schedules::duty_minor(goods_minor, duty_rate.total_rate_bp);
    let insurance_minor = minor_bp(
        goods_minor.saturating_add(input.freight_minor),
        input.insurance_bp,
    );
    let total = goods_minor
        .saturating_add(duty_minor)
        .saturating_add(input.freight_minor)
        .saturating_add(insurance_minor)
        .saturating_add(input.brokerage_minor)
        .saturating_add(input.haulage_minor);
    let per_unit = total / input.units;
    let markup_bp = bp_over(goods_minor, total.saturating_sub(goods_minor));
    Some(LandedCostBreakdown {
        goods_minor,
        duty_minor,
        freight_minor: input.freight_minor,
        insurance_minor,
        brokerage_minor: input.brokerage_minor,
        haulage_minor: input.haulage_minor,
        total_minor: total,
        per_unit_minor: per_unit,
        markup_over_fob_bp: markup_bp,
        duty_rate_bp: duty_rate.total_rate_bp,
        schedule_label: duty_rate.base_label,
    })
}

/// `bp` basis points of `value`, floored (integer money).
#[must_use]
pub fn minor_bp(value_minor: u64, bp: i64) -> u64 {
    if bp <= 0 {
        return 0;
    }
    let product = u128::from(value_minor) * u128::from(bp.unsigned_abs());
    u64::try_from(product / 10_000).unwrap_or(u64::MAX)
}

/// Markup of `delta` over `base`, in basis points (floored).
#[must_use]
pub fn bp_over(base_minor: u64, delta_minor: u64) -> u64 {
    if base_minor == 0 {
        return 0;
    }
    let product = u128::from(delta_minor) * 10_000;
    u64::try_from(product / u128::from(base_minor)).unwrap_or(u64::MAX)
}

/// Quote vs actual variance for one shipment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variance {
    /// Quoted total, minor units.
    pub quote_minor: u64,
    /// Actual total, minor units.
    pub actual_minor: u64,
    /// actual - quote (signed; positive = overrun).
    pub delta_minor: i64,
    /// |delta| / quote, in basis points.
    pub relative_bp: u64,
    /// Whether the variance is within the tolerance.
    pub within_tolerance: bool,
}

/// Compare a quote against actuals.
///
/// Tolerance is expressed in basis points of the quote (200 bp = 2%,
/// the Phase-1 KPI; 300 bp at Phase 1 per the plan is 300).
#[must_use]
pub fn quote_vs_actual(quote_minor: u64, actual_minor: u64, tolerance_bp: u64) -> Variance {
    let delta = if actual_minor >= quote_minor {
        i64::try_from(actual_minor - quote_minor).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(quote_minor - actual_minor).unwrap_or(i64::MAX)
    };
    let denom = quote_minor.max(1);
    let relative = u128::from(actual_minor.abs_diff(quote_minor)) * 10_000 / u128::from(denom);
    let relative_bp = u64::try_from(relative).unwrap_or(u64::MAX);
    Variance {
        quote_minor,
        actual_minor,
        delta_minor: delta,
        relative_bp,
        within_tolerance: relative_bp <= tolerance_bp,
    }
}
