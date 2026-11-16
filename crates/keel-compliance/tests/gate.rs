//! Gate evaluation tests: UKCA electronics on the UK lane, missing
//! docs blocked, unknown HS default-deny, evidence log append.

use chrono::NaiveDate;
use keel_compliance::{
    GateLog, Lane, MatrixEntry, ProvidedDoc, RequiredDoc, RequirementsMatrix, evaluate,
};

fn uk_matrix() -> RequirementsMatrix {
    let mut m = RequirementsMatrix::new();
    // Consumer electronics on the UK lane: safety doc + UKCA.
    m.insert(MatrixEntry {
        hs_prefix: "85".into(),
        lane: Lane::Uk,
        required: vec![RequiredDoc::ProductSafetyDoc, RequiredDoc::Ukca],
    })
    .unwrap();
    // Lithium cells: UN 38.3 ADDS to the electronics base (merged, not
    // replaced - a battery product needs both).
    m.insert(MatrixEntry {
        hs_prefix: "8507".into(),
        lane: Lane::Uk,
        required: vec![RequiredDoc::LithiumUn383],
    })
    .unwrap();
    m
}

/// The full doc set for a gated electronics SKU on the UK lane.
fn full_electronics_docs() -> Vec<ProvidedDoc> {
    docs(&[
        (RequiredDoc::ProductSafetyDoc, "PS-2026-001"),
        (RequiredDoc::Ukca, "UKCA-7712"),
        (RequiredDoc::LithiumUn383, "UN38.3-2026"),
    ])
}

fn docs(pairs: &[(RequiredDoc, &str)]) -> Vec<ProvidedDoc> {
    pairs
        .iter()
        .map(|(doc, reference)| ProvidedDoc {
            doc: doc.clone(),
            reference: reference.to_string(),
        })
        .collect()
}

#[test]
fn all_docs_present_passes() {
    let m = uk_matrix();
    let provided = full_electronics_docs();
    let outcome = evaluate(&m, "8507.60", Lane::Uk, &provided);
    assert!(matches!(outcome, keel_compliance::GateOutcome::Pass));
}

#[test]
fn missing_docs_block_with_reasons() {
    let m = uk_matrix();
    // Only the safety doc: UKCA and the lithium summary are missing.
    let provided = docs(&[(RequiredDoc::ProductSafetyDoc, "PS-2026-001")]);
    let outcome = evaluate(&m, "8507.60", Lane::Uk, &provided);
    match &outcome {
        keel_compliance::GateOutcome::Blocked { missing } => {
            assert_eq!(missing.len(), 2);
            assert_eq!(missing[0].doc, RequiredDoc::Ukca);
            assert_eq!(missing[0].display, "UKCA conformity mark");
            assert_eq!(missing[1].doc, RequiredDoc::LithiumUn383);
        }
        other => panic!("expected blocked, got {other:?}"),
    }
}

#[test]
fn empty_reference_does_not_count() {
    let m = uk_matrix();
    let provided = docs(&[
        (RequiredDoc::ProductSafetyDoc, "PS-2026-001"),
        (RequiredDoc::Ukca, ""), // present but blank = not provided
    ]);
    let outcome = evaluate(&m, "8507.60", Lane::Uk, &provided);
    assert!(matches!(
        outcome,
        keel_compliance::GateOutcome::Blocked { .. }
    ));
}

#[test]
fn ungated_hs_prefix_default_denies() {
    let m = uk_matrix();
    // 6109 (knitwear) has no matrix entry -> blocked, not silently OK.
    let outcome = evaluate(&m, "6109.10", Lane::Uk, &[]);
    assert!(matches!(outcome, keel_compliance::GateOutcome::Ungated));
}

#[test]
fn longest_prefix_adds_lithium_requirement() {
    let m = uk_matrix();
    // 8507 (batteries) carries the UN 38.3 requirement on top of the
    // "85" electronics base.
    let provided = docs(&[
        (RequiredDoc::ProductSafetyDoc, "PS-1"),
        (RequiredDoc::Ukca, "UKCA-1"),
        (RequiredDoc::LithiumUn383, "UN38.3-2026"),
    ]);
    let outcome = evaluate(&m, "8507.60", Lane::Uk, &provided);
    assert!(matches!(outcome, keel_compliance::GateOutcome::Pass));
}

#[test]
fn gate_log_appends_every_decision() {
    let mut log = GateLog::new();
    let m = uk_matrix();
    let pass_docs = full_electronics_docs();
    let decided_at = NaiveDate::from_ymd_opt(2026, 11, 15)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .to_string();

    let o1 = log.gate(&m, "M-1", "8507.60", Lane::Uk, &pass_docs, &decided_at);
    let o2 = log.gate(&m, "M-1", "6109.10", Lane::Uk, &[], &decided_at);
    assert!(matches!(o1, keel_compliance::GateOutcome::Pass));
    assert!(matches!(o2, keel_compliance::GateOutcome::Ungated));

    let entries = log.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].seq, 1);
    assert_eq!(entries[1].seq, 2);
    assert_eq!(entries[0].merchant_id, "M-1");
    assert_eq!(entries[1].hs_code, "6109.10");
}
