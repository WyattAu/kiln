//! Admin Keel endpoints: landed-cost quotes + compliance gate checks.
//!
//! Thin JSON wrappers over the pure-domain crates (K1-K4) - no
//! storage, no side effects. The merchant console (K5) composes these
//! into the PO flow. Rate data comes from the caller (UK GT lookup)
//! until a tariff dataset deployment lands (K1.2).

use axum::Json;
use ecom_core::{ApiResponse, CoreError};
use keel_landed_cost::{LandedCostInput, calculate, quote_vs_actual};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::middleware::auth::RequireAdmin;

fn parse_date(s: &str) -> Result<chrono::NaiveDate, CoreError> {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| CoreError::BadRequest(format!("bad date '{s}': {e}")))
}

#[derive(Debug, Deserialize)]
pub struct QuoteRequest {
    pub hs_code: String,
    /// ISO origin country code (e.g. `CN`).
    pub origin: String,
    pub units: u64,
    /// Factory invoice per unit, minor units.
    pub unit_fob_minor: u64,
    /// Freight + origin charges, minor units.
    pub freight_minor: u64,
    /// Insurance in basis points of CIF.
    #[serde(default)]
    pub insurance_bp: i64,
    /// Customs entry + brokerage, minor units.
    pub brokerage_minor: u64,
    /// Destination haulage, minor units.
    pub haulage_minor: u64,
    /// Duty rate in basis points (from the UK GT lookup).
    pub rate_bp: i64,
    /// Rate label for the breakdown.
    #[serde(default)]
    pub rate_label: String,
    /// Quote date, `YYYY-MM-DD`.
    pub on_date: String,
}

/// POST /api/v1/admin/keel/quote — landed-cost breakdown.
///
/// The caller supplies the duty rate (from the UK GT lookup) until a
/// tariff dataset deployment (K1.2) lets the endpoint resolve from
/// the schedule graph directly.
pub async fn quote(
    _auth: RequireAdmin,
    Json(body): Json<QuoteRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let on_date = parse_date(&body.on_date)?;
    let input = LandedCostInput {
        hs_code: body.hs_code.clone(),
        origin: body.origin.clone(),
        units: body.units,
        unit_fob_minor: body.unit_fob_minor,
        freight_minor: body.freight_minor,
        insurance_bp: body.insurance_bp,
        brokerage_minor: body.brokerage_minor,
        haulage_minor: body.haulage_minor,
        on_date,
    };
    // The schedule graph here resolves the caller-supplied rate so
    // the breakdown carries the label + additive layers correctly.
    let mut schedules = keel_schedules::ScheduleGraph::new();
    schedules
        .insert(keel_schedules::ScheduleEntry {
            hs_prefix: body.hs_code.clone(),
            origin: keel_schedules::Origin::Any,
            effective_from: on_date,
            effective_to: None,
            rate_bp: body.rate_bp,
            label: if body.rate_label.is_empty() {
                "caller-supplied rate".into()
            } else {
                body.rate_label.clone()
            },
            kind: keel_schedules::EntryKind::Base,
        })
        .map_err(|e| CoreError::BadRequest(e.to_string()))?;
    let breakdown = calculate(&input, &schedules)
        .ok_or_else(|| CoreError::BadRequest("no duty schedule matches this HS code".into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(breakdown).unwrap_or(json!({})),
    )))
}

#[derive(Debug, Deserialize)]
pub struct VarianceRequest {
    pub quote_minor: u64,
    pub actual_minor: u64,
    /// Tolerance in basis points (default 200 = the 2% KPI).
    #[serde(default)]
    pub tolerance_bp: Option<u64>,
}

/// POST /api/v1/admin/keel/variance — quote vs actual.
pub async fn variance(
    Json(body): Json<VarianceRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let tolerance = body.tolerance_bp.unwrap_or(200);
    let v = quote_vs_actual(body.quote_minor, body.actual_minor, tolerance);
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(v).unwrap_or(json!({})),
    )))
}

#[derive(Debug, Deserialize)]
pub struct ComplianceCheckRequest {
    pub hs_code: String,
    /// Destination lane: uk | us | eu.
    pub lane: String,
    /// Required documents for this HS prefix x lane (from the UK GT
    /// requirements lookup). Each: {doc, display}.
    pub required: Vec<Value>,
    /// Documents the merchant has presented: [{doc, reference}].
    #[serde(default)]
    pub provided: Vec<Value>,
}

/// POST /api/v1/admin/keel/compliance — gate evaluation.
///
/// The caller supplies the requirements (from the UK GT matrix
/// lookup) and the merchant's provided docs; the gate evaluates and
/// returns Pass/Blocked/Ungated with missing docs listed.
pub async fn compliance_check(
    Json(body): Json<ComplianceCheckRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let lane = match body.lane.as_str() {
        "uk" => keel_compliance::Lane::Uk,
        "us" => keel_compliance::Lane::Us,
        "eu" => keel_compliance::Lane::Eu,
        other => {
            return Err(CoreError::BadRequest(format!(
                "unknown lane '{other}' (allowed: uk, us, eu)"
            )));
        }
    };
    let mut matrix = keel_compliance::RequirementsMatrix::new();
    for (i, req) in body.required.iter().enumerate() {
        let hs_prefix = req
            .get("hs_prefix")
            .and_then(Value::as_str)
            .unwrap_or(&body.hs_code)
            .to_string();
        let docs: Vec<keel_compliance::RequiredDoc> = req
            .get("required")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| serde_json::from_value(d.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let _ = i;
        matrix
            .insert(keel_compliance::MatrixEntry {
                hs_prefix,
                lane,
                required: docs,
            })
            .map_err(|e| CoreError::BadRequest(e.to_string()))?;
    }
    let provided: Vec<keel_compliance::ProvidedDoc> = body
        .provided
        .iter()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .collect();
    let outcome = keel_compliance::evaluate(&matrix, &body.hs_code, lane, &provided);
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(outcome).unwrap_or(json!({})),
    )))
}
