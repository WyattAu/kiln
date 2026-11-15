//! Integration tests for resolution scenarios.
use chrono::NaiveDate;
use keel_schedules::{EntryKind, Origin, ScheduleEntry, ScheduleGraph, duty_minor};

const fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn entry(
    hs: &str,
    origin: Origin,
    from: NaiveDate,
    rate_bp: i64,
    label: &str,
    kind: EntryKind,
) -> ScheduleEntry {
    ScheduleEntry {
        hs_prefix: hs.to_string(),
        origin,
        effective_from: from,
        effective_to: None,
        rate_bp,
        label: label.to_string(),
        kind,
    }
}

#[test]
fn base_rate_and_duty_calculation() {
    let mut g = ScheduleGraph::new();
    g.insert(entry(
        "9405",
        Origin::Any,
        d(2026, 1, 1),
        470,
        "UK GT 2026 lamps",
        EntryKind::Base,
    ))
    .unwrap();
    let r = g
        .resolve("9405.40.10", "CN", d(2026, 3, 1))
        .expect("resolves");
    assert_eq!(r.base_rate_bp, 470);
    assert_eq!(r.total_rate_bp, 470);
    // £100.00 goods at 4.7% = £4.70 (10000 minor * 470bp / 10000 = 470 minor)
    assert_eq!(
        g.duty_for("9405.40.10", "CN", d(2026, 3, 1), 10_000),
        Some(470)
    );
    assert_eq!(duty_minor(10_000, 470), 470);
}

#[test]
fn effective_date_transition() {
    let mut g = ScheduleGraph::new();
    g.insert(entry(
        "9405",
        Origin::Any,
        d(2026, 1, 1),
        470,
        "UK GT 2026",
        EntryKind::Base,
    ))
    .unwrap();
    g.insert(entry(
        "9405",
        Origin::Any,
        d(2027, 1, 1),
        520,
        "UK GT 2027",
        EntryKind::Base,
    ))
    .unwrap();
    let before = g.resolve("9405", "CN", d(2026, 12, 31)).unwrap();
    let after = g.resolve("9405", "CN", d(2027, 1, 2)).unwrap();
    assert_eq!(before.base_rate_bp, 470);
    assert_eq!(after.base_rate_bp, 520);
    assert_eq!(before.base_label, "UK GT 2026");
}

#[test]
fn country_specific_beats_any() {
    let mut g = ScheduleGraph::new();
    g.insert(entry(
        "8517",
        Origin::Any,
        d(2026, 1, 1),
        0,
        "UK GT phones 0%",
        EntryKind::Base,
    ))
    .unwrap();
    g.insert(entry(
        "8517",
        Origin::country("CN"),
        d(2026, 1, 1),
        0,
        "CN phones 0%",
        EntryKind::Base,
    ))
    .unwrap();
    let r = g.resolve("8517.12.00", "CN", d(2026, 6, 1)).unwrap();
    assert_eq!(r.base_label, "CN phones 0%");
    // A non-CN origin falls back to ANY.
    let r2 = g.resolve("8517.12.00", "US", d(2026, 6, 1)).unwrap();
    assert_eq!(r2.base_label, "UK GT phones 0%");
}

#[test]
fn longer_prefix_wins() {
    let mut g = ScheduleGraph::new();
    g.insert(entry(
        "9405",
        Origin::Any,
        d(2026, 1, 1),
        470,
        "lamps",
        EntryKind::Base,
    ))
    .unwrap();
    g.insert(entry(
        "9405.40",
        Origin::Any,
        d(2026, 1, 1),
        240,
        "reading lamps",
        EntryKind::Base,
    ))
    .unwrap();
    let r = g.resolve("9405.40.10", "CN", d(2026, 6, 1)).unwrap();
    assert_eq!(r.base_rate_bp, 240);
    // A sibling code keeps the generic rate.
    let r2 = g.resolve("9405.99.90", "CN", d(2026, 6, 1)).unwrap();
    assert_eq!(r2.base_rate_bp, 470);
}

#[test]
fn additive_layers_stack() {
    let mut g = ScheduleGraph::new();
    g.insert(entry(
        "8541",
        Origin::country("CN"),
        d(2026, 1, 1),
        0,
        "base 0%",
        EntryKind::Base,
    ))
    .unwrap();
    g.insert(entry(
        "8541",
        Origin::country("CN"),
        d(2026, 7, 23),
        1250,
        "Section 301 tranche",
        EntryKind::Additive,
    ))
    .unwrap();
    let before = g.resolve("8541", "CN", d(2026, 7, 22)).unwrap();
    let after = g.resolve("8541", "CN", d(2026, 8, 1)).unwrap();
    assert_eq!(before.total_rate_bp, 0);
    assert_eq!(after.total_rate_bp, 1250);
    assert_eq!(after.additive_bp, 1250);
    // Duty on £200.00 goods at 12.5% = £25.00.
    assert_eq!(g.duty_for("8541", "CN", d(2026, 8, 1), 20_000), Some(2_500));
}

#[test]
fn no_match_is_none() {
    let g = ScheduleGraph::new();
    assert!(g.resolve("9999", "CN", d(2026, 6, 1)).is_none());
    assert_eq!(g.duty_for("9999", "CN", d(2026, 6, 1), 100), None);
}

#[test]
fn validation_rejects_bad_entries() {
    let mut g = ScheduleGraph::new();
    assert!(
        g.insert(entry(
            "",
            Origin::Any,
            d(2026, 1, 1),
            100,
            "empty hs",
            EntryKind::Base
        ))
        .is_err()
    );
    assert!(
        g.insert(entry(
            "9405",
            Origin::Any,
            d(2026, 1, 1),
            -5,
            "negative",
            EntryKind::Base
        ))
        .is_err()
    );
    let mut inverted = entry(
        "9405",
        Origin::Any,
        d(2026, 1, 1),
        100,
        "inverted",
        EntryKind::Base,
    );
    inverted.effective_to = Some(d(2025, 1, 1));
    assert!(g.insert(inverted).is_err());
}
