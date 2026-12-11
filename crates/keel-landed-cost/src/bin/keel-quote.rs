//! keel-quote — CLI landed-cost quoter for the Keel teardown demo.
//!
//! Loads a duty schedule JSON file and computes the landed-cost
//! breakdown. Outputs JSON (stdout) and human-readable teardown
//! (stderr) — the founder's sales-call tool from Keel Phase 0.

use chrono::NaiveDate;
use clap::Parser;
use keel_landed_cost::{LandedCostInput, calculate, quote_vs_actual};
use keel_schedules::{EntryKind, Origin, ScheduleEntry, ScheduleGraph};

#[derive(Parser)]
#[command(about = "Keel landed-cost quoter (teardown demo tool)")]
struct Cli {
    /// Path to the duty schedule JSON file
    #[arg(long)]
    schedule: String,
    /// HS code (dot-separated, e.g. 9405.40)
    #[arg(long)]
    hs_code: String,
    /// ISO origin country code (e.g. CN)
    #[arg(long, default_value = "CN")]
    origin: String,
    /// Units in the order
    #[arg(long)]
    units: u64,
    /// Factory invoice per unit, minor units (cents)
    #[arg(long)]
    unit_fob_minor: u64,
    /// Freight + origin charges, minor units
    #[arg(long)]
    freight_minor: u64,
    /// Insurance in basis points of CIF
    #[arg(long, default_value = "40")]
    insurance_bp: i64,
    /// Customs entry + brokerage, minor units
    #[arg(long, default_value = "19000")]
    brokerage_minor: u64,
    /// Destination haulage, minor units
    #[arg(long, default_value = "17500")]
    haulage_minor: u64,
    /// Quote date (YYYY-MM-DD)
    #[arg(long, default_value = "2026-01-01")]
    on_date: String,
    /// Optional: actual landed cost for variance (minor units)
    #[arg(long)]
    actual_minor: Option<u64>,
    /// Output format: json | text (default both; JSON to stdout, text to stderr)
    #[arg(long, default_value = "both")]
    output: String,
}

#[derive(serde::Deserialize)]
struct JsonSchedule {
    hs_prefix: String,
    #[serde(default)]
    origin: Option<String>,
    effective_from: NaiveDate,
    effective_to: Option<NaiveDate>,
    rate_bp: i64,
    label: String,
    #[serde(default = "default_kind")]
    kind: String,
}

fn default_kind() -> String {
    "base".to_string()
}

fn load_schedule(path: &str) -> Result<ScheduleGraph, Box<dyn std::error::Error>> {
    let content = std::fs::read_to_string(path)?;
    let entries: Vec<JsonSchedule> = serde_json::from_str(&content)?;
    let mut g = ScheduleGraph::new();
    for e in entries {
        let kind = match e.kind.as_str() {
            "additive" => EntryKind::Additive,
            _ => EntryKind::Base,
        };
        let origin = e
            .origin
            .as_ref()
            .map_or(Origin::Any, |c| Origin::Country(c.clone()));
        g.insert(ScheduleEntry {
            hs_prefix: e.hs_prefix,
            origin,
            effective_from: e.effective_from,
            effective_to: e.effective_to,
            rate_bp: e.rate_bp,
            label: e.label,
            kind,
        })?;
    }
    Ok(g)
}

#[derive(serde::Serialize)]
struct Teardown {
    hs_code: String,
    origin: String,
    units: u64,
    schedule_label: String,
    duty_rate_bp: i64,
    goods_minor: u64,
    duty_minor: u64,
    freight_minor: u64,
    insurance_minor: u64,
    brokerage_minor: u64,
    haulage_minor: u64,
    total_minor: u64,
    per_unit_minor: u64,
    markup_over_fob_bp: u64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let on_date = NaiveDate::parse_from_str(&cli.on_date, "%Y-%m-%d")
        .map_err(|e| format!("bad --on-date '{}': {e}", cli.on_date))?;

    let schedules = load_schedule(&cli.schedule)?;
    let input = LandedCostInput {
        hs_code: cli.hs_code.clone(),
        origin: cli.origin.clone(),
        units: cli.units,
        unit_fob_minor: cli.unit_fob_minor,
        freight_minor: cli.freight_minor,
        insurance_bp: cli.insurance_bp,
        brokerage_minor: cli.brokerage_minor,
        haulage_minor: cli.haulage_minor,
        on_date,
    };

    let Some(b) = calculate(&input, &schedules) else {
        return Err(format!(
            "no duty schedule matches HS '{}' from '{}' on {}",
            cli.hs_code, cli.origin, cli.on_date
        )
        .into());
    };

    let teardown = Teardown {
        hs_code: cli.hs_code.clone(),
        origin: cli.origin.clone(),
        units: cli.units,
        schedule_label: b.schedule_label.clone(),
        duty_rate_bp: b.duty_rate_bp,
        goods_minor: b.goods_minor,
        duty_minor: b.duty_minor,
        freight_minor: b.freight_minor,
        insurance_minor: b.insurance_minor,
        brokerage_minor: b.brokerage_minor,
        haulage_minor: b.haulage_minor,
        total_minor: b.total_minor,
        per_unit_minor: b.per_unit_minor,
        markup_over_fob_bp: b.markup_over_fob_bp,
    };

    println!("{}", serde_json::to_string_pretty(&teardown)?);

    eprintln!("\n=== Landed Cost Teardown ===");
    eprintln!("HS code:         {}", teardown.hs_code);
    eprintln!("Origin:          {}", teardown.origin);
    eprintln!("Units:           {}", teardown.units);
    eprintln!(
        "Schedule:        {} ({} bp)",
        teardown.schedule_label, teardown.duty_rate_bp
    );
    eprintln!("---");
    eprintln!("Goods (FOB):     {}", teardown.goods_minor);
    eprintln!("Duty:            {}", teardown.duty_minor);
    eprintln!("Freight:         {}", teardown.freight_minor);
    eprintln!("Insurance:       {}", teardown.insurance_minor);
    eprintln!("Brokerage:       {}", teardown.brokerage_minor);
    eprintln!("Haulage:         {}", teardown.haulage_minor);
    eprintln!("Total landed:    {}", teardown.total_minor);
    eprintln!("Per unit:        {}", teardown.per_unit_minor);
    eprintln!("Markup over FOB: {} bp", teardown.markup_over_fob_bp);

    if let Some(actual) = cli.actual_minor {
        let v = quote_vs_actual(teardown.total_minor, actual, 200);
        eprintln!("---");
        eprintln!("Quote:           {}", v.quote_minor);
        eprintln!("Actual:          {}", v.actual_minor);
        eprintln!("Delta:           {} minor", v.delta_minor);
        eprintln!("Variance:        {} bp ({})", v.relative_bp, {
            if v.within_tolerance {
                "within tolerance"
            } else {
                "EXCEEDED"
            }
        });
    }

    let _ = &cli.output;
    Ok(())
}
