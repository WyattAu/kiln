//! Golden test: the worked LED-desk-lamp example from the Keel plan
//! (Section 7.2), plus variance KPIs (Section 14: <=2% quote-vs-actual).
//!
//! SKU: LED desk lamp, FOB Shenzhen $6.20, MOQ 1,000, LCL to Felixstowe.
//! Plan numbers (illustrative): freight ~$410, insurance 0.4% of CIF,
//! UK duty ~4.7% (HS 9405), brokerage ~$190, haulage ~$175, total
//! ~$7,291 = ~$7.29/unit = ~+17.6% over FOB.

use chrono::NaiveDate;
use keel_landed_cost::{LandedCostInput, bp_over, calculate, quote_vs_actual};
use keel_schedules::{EntryKind, Origin, ScheduleEntry, ScheduleGraph};

const TOLERANCE_BP: u64 = 200; // 2% Phase-2 KPI

fn uk_schedule() -> ScheduleGraph {
    let mut g = ScheduleGraph::new();
    g.insert(ScheduleEntry {
        hs_prefix: "9405".into(),
        origin: Origin::Any,
        effective_from: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        effective_to: None,
        rate_bp: 470, // 4.7% - UK GT lamps
        label: "UK Global Tariff 2026".into(),
        kind: EntryKind::Base,
    })
    .unwrap();
    g
}

fn lamp_input() -> LandedCostInput {
    LandedCostInput {
        hs_code: "9405".into(),
        origin: "CN".into(),
        units: 1_000,
        unit_fob_minor: 620,   // $6.20 in cents
        freight_minor: 41_000, // ~$410
        insurance_bp: 40,      // 0.4% of CIF
        brokerage_minor: 19_000,
        haulage_minor: 17_500,
        on_date: NaiveDate::from_ymd_opt(2026, 3, 15).unwrap(),
    }
}

#[test]
fn golden_worked_example_totals() {
    let b = calculate(&lamp_input(), &uk_schedule()).expect("resolves");
    // Goods: 1,000 x $6.20 = $6,200.00
    assert_eq!(b.goods_minor, 620_000);
    // Duty: 4.7% x $6,200 = $291.40
    assert_eq!(b.duty_minor, 29_140);
    assert_eq!(b.duty_rate_bp, 470);
    // Insurance: 0.4% x ($6,200 + $410) = $26.44
    assert_eq!(b.insurance_minor, 2_644);
    // Total: $7,292.84 (the plan's ~$7,291 rounded insurance to $25;
    // exact 0.4% CIF is $26.44).
    assert_eq!(b.total_minor, 729_284);
}

#[test]
fn golden_per_unit_and_markup() {
    let b = calculate(&lamp_input(), &uk_schedule()).expect("resolves");
    // $7.29284/unit -> 729c (floored).
    assert_eq!(b.per_unit_minor, 729);
    // Markup over FOB: delta $109,284 on $620,000 = 1,762 bp (~17.6%).
    assert_eq!(b.markup_over_fob_bp, 1_762);
}

#[test]
fn quote_within_tolerance_passes() {
    // Quote $719,000 vs actual $729,284: 143 bp = 1.43% -> within 2%.
    let v = quote_vs_actual(719_000, 729_284, TOLERANCE_BP);
    assert!(v.within_tolerance);
    assert!(v.delta_minor > 0); // slight overrun
}

#[test]
fn quote_outside_tolerance_flags() {
    // Merchant quoted the naive pre-duty $680,000; actual $729,284 is
    // 724 bp over - this is the sales wedge.
    let v = quote_vs_actual(680_000, 729_284, TOLERANCE_BP);
    assert!(!v.within_tolerance);
    assert!(v.relative_bp > TOLERANCE_BP);
}

#[test]
fn zero_units_is_none() {
    let mut input = lamp_input();
    input.units = 0;
    assert!(calculate(&input, &uk_schedule()).is_none());
}

#[test]
fn no_schedule_match_is_none() {
    let mut input = lamp_input();
    input.hs_code = "9999".into();
    assert!(calculate(&input, &uk_schedule()).is_none());
}

#[test]
fn markup_helper_matches_breakdown() {
    // bp_over sanity: $5,000 delta over $6,200 goods = ~8,065 bp.
    assert_eq!(bp_over(620_000, 109_144), 1_760);
}
