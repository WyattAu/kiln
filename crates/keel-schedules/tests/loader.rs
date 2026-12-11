//! Integration tests for JSON loading scenarios.
use chrono::NaiveDate;
use keel_schedules::{EntryKind, Origin, ScheduleEntry, ScheduleGraph};

#[derive(serde::Deserialize)]
struct JsonEntry {
    hs_prefix: String,
    #[serde(default)]
    origin: Option<String>,
    effective_from: NaiveDate,
    effective_to: Option<NaiveDate>,
    rate_bp: i64,
    label: String,
    #[serde(default = "default_kind")]
    kind: EntryKind,
}

const fn default_kind() -> EntryKind {
    EntryKind::Base
}

fn load_str(graph: &mut ScheduleGraph, json: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let entries: Vec<JsonEntry> = serde_json::from_str(json)?;
    let mut count = 0;
    for e in entries {
        let origin = e.origin.map_or(Origin::Any, |c| Origin::country(&c));
        graph.insert(ScheduleEntry {
            hs_prefix: e.hs_prefix,
            origin,
            effective_from: e.effective_from,
            effective_to: e.effective_to,
            rate_bp: e.rate_bp,
            label: e.label,
            kind: e.kind,
        })?;
        count += 1;
    }
    Ok(count)
}

#[test]
fn loads_a_json_schedule_document() {
    let mut g = ScheduleGraph::new();
    let json = r#"[
        {"hs_prefix": "9405", "effective_from": "2026-01-01", "rate_bp": 470, "label": "UK GT"},
        {"hs_prefix": "6109", "origin": "CN", "effective_from": "2026-01-01", "rate_bp": 1200, "label": "CN knitwear"}
    ]"#;
    assert_eq!(load_str(&mut g, json).expect("loads"), 2);
    let r = g
        .resolve(
            "6109.10",
            "CN",
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
        )
        .unwrap();
    assert_eq!(r.base_rate_bp, 1200);
}
