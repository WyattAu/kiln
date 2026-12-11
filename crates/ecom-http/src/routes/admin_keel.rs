//! Admin Keel endpoints: landed-cost quotes + compliance gate checks.
//!
//! Thin JSON wrappers over the pure-domain crates (K1-K4), backed by
//! KeelRepo for persistent matrix entries, gate decisions, and saved
//! quotes. The merchant console (K5) composes these into the PO flow.

use axum::extract::State;
use axum::Json;
use ecom_core::{ApiResponse, CoreError};
use keel_compliance::matrix::{MatrixEntry, RequiredDoc, RequirementsMatrix};
use keel_landed_cost::{calculate, quote_vs_actual, LandedCostInput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

fn parse_date(s: &str) -> Result<chrono::NaiveDate, CoreError> {
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| CoreError::BadRequest(format!("bad date '{s}': {e}")))
}

// ── Landed-cost quote ────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct QuoteRequest {
    pub hs_code: String,
    pub origin: String,
    pub units: u64,
    pub unit_fob_minor: u64,
    pub freight_minor: u64,
    #[serde(default)]
    pub insurance_bp: i64,
    pub brokerage_minor: u64,
    pub haulage_minor: u64,
    /// Duty rate in basis points (from the UK GT lookup).
    pub rate_bp: i64,
    #[serde(default)]
    pub rate_label: String,
    pub on_date: String,
    /// Save the quote for future variance tracking.
    #[serde(default)]
    pub save: bool,
}

/// POST /api/v1/admin/keel/quote — landed-cost breakdown.
pub async fn quote(
    State(state): State<AppState>,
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
    let breakdown = calculate(&input, &schedules).ok_or_else(|| {
        CoreError::BadRequest("no duty schedule matches this HS code".into())
    })?;

    // Persist the quote for variance tracking.
    if body.save {
        let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
        let row = ecom_db::repositories::keel_repo::KeelQuoteRow {
            id: uuid::Uuid::new_v4(),
            hs_code: body.hs_code.clone(),
            origin: body.origin.clone(),
            units: body.units as i64,
            unit_fob_minor: body.unit_fob_minor as i64,
            freight_minor: body.freight_minor as i64,
            insurance_bp: body.insurance_bp as i32,
            brokerage_minor: body.brokerage_minor as i64,
            haulage_minor: body.haulage_minor as i64,
            duty_rate_bp: breakdown.duty_rate_bp as i32,
            schedule_label: breakdown.schedule_label.clone(),
            goods_minor: breakdown.goods_minor as i64,
            duty_minor: breakdown.duty_minor as i64,
            insurance_minor: breakdown.insurance_minor as i64,
            total_minor: breakdown.total_minor as i64,
            per_unit_minor: breakdown.per_unit_minor as i64,
            markup_over_fob_bp: breakdown.markup_over_fob_bp as i64,
            quoted_at: chrono::Utc::now(),
        };
        let quote_id = repo
            .insert_quote(&row)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        let mut body = serde_json::to_value(breakdown).unwrap_or(json!({}));
        body["quote_id"] = json!(quote_id);
        return Ok(Json(ApiResponse::ok(body)));
    }

    Ok(Json(ApiResponse::ok(
        serde_json::to_value(breakdown).unwrap_or(json!({})),
    )))
}

#[derive(Debug, Deserialize)]
pub struct VarianceRequest {
    pub quote_minor: u64,
    pub actual_minor: u64,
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

// ── Matrix (persistent requirements source) ──────────────────────

#[derive(Debug, Deserialize)]
pub struct MatrixUpsertRequest {
    pub hs_prefix: String,
    pub lane: String,
    /// Document kinds required for this prefix x lane (snake_case
    /// RequiredDoc codes, e.g. "product_safety_doc", "ukca").
    pub required: Vec<String>,
}

/// POST /api/v1/admin/keel/matrix — upsert one requirements entry.
/// Validated with the same rules as keel-compliance (non-empty
/// requirements; an exemption must be an explicit empty list at a
/// more-specific prefix, so we reject empty here at the API too).
pub async fn matrix_upsert(
    State(state): State<AppState>,
    Json(body): Json<MatrixUpsertRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let lane = parse_lane(&body.lane)?;
    if body.hs_prefix.is_empty() {
        return Err(CoreError::Validation("hs_prefix must not be empty".into()));
    }
    if body.required.is_empty() {
        return Err(CoreError::Validation(
            "requirements must not be empty (an ungated SKU must be explicit in the domain layer, not an API accident)".into(),
        ));
    }
    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    let docs = json!(body.required);
    repo.upsert_matrix_entry(&body.hs_prefix, lane, docs.clone())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "hs_prefix": body.hs_prefix,
        "lane": body.lane,
        "required": docs,
    }))))
}

/// GET /api/v1/admin/keel/matrix — all matrix entries.
pub async fn matrix_list(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    let entries = repo
        .list_matrix_entries()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(entries).unwrap_or(json!([])),
    )))
}

fn parse_lane(lane: &str) -> Result<&'static str, CoreError> {
    match lane {
        "uk" => Ok("uk"),
        "us" => Ok("us"),
        "eu" => Ok("eu"),
        other => Err(CoreError::BadRequest(format!(
            "unknown lane '{other}' (allowed: uk, us, eu)"
        ))),
    }
}

/// Build the evaluation matrix: from the request's ad-hoc `required`
/// list when supplied (back-compat), otherwise from the persistent
/// DB matrix. When the DB has no covering entry the matrix stays
/// empty and `evaluate` returns `Ungated` (default-deny).
async fn build_matrix(
    state: &AppState,
    hs_code: &str,
    lane: keel_compliance::matrix::Lane,
    required: &[Value],
) -> Result<RequirementsMatrix, CoreError> {
    let mut matrix = RequirementsMatrix::new();
    if !required.is_empty() {
        for req in required {
            let hs_prefix = req
                .get("hs_prefix")
                .and_then(Value::as_str)
                .unwrap_or(hs_code)
                .to_string();
            let docs: Vec<RequiredDoc> = req
                .get("required")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|d| serde_json::from_value(d.clone()).ok())
                        .collect()
                })
                .unwrap_or_default();
            matrix
                .insert(MatrixEntry { hs_prefix, lane, required: docs })
                .map_err(|e| CoreError::BadRequest(e.to_string()))?;
        }
        return Ok(matrix);
    }
    let lane_str = match lane {
        keel_compliance::matrix::Lane::Uk => "uk",
        keel_compliance::matrix::Lane::Us => "us",
        keel_compliance::matrix::Lane::Eu => "eu",
    };
    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    if let Some(docs_json) = repo
        .get_matrix_requirements(hs_code, lane_str)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
    {
        let docs: Vec<RequiredDoc> = docs_json
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|d| serde_json::from_value(d.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        matrix
            .insert(MatrixEntry {
                hs_prefix: hs_code.to_string(),
                lane,
                required: docs,
            })
            .map_err(|e| CoreError::BadRequest(e.to_string()))?;
    }
    Ok(matrix)
}

/// GET /api/v1/admin/keel/quotes — saved landed-cost quotes, newest
/// first (the variance-tracking feed for K5).
#[derive(Debug, Deserialize)]
pub struct ListQuotesQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

pub async fn list_quotes(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ListQuotesQuery>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    let quotes = repo
        .list_quotes(q.limit.unwrap_or(50).clamp(1, 500))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(quotes).unwrap_or(json!([])),
    )))
}

// ── POs (gate-enforced) ──────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreatePoRequest {
    pub po_number: String,
    pub hs_code: String,
    pub lane: String,
    pub units: u64,
    pub unit_fob_minor: u64,
    /// Create from a saved landed-cost quote: hs_code, units, and
    /// unit_fob_minor come from the quote and override the fields
    /// above (the operational quote→gate→PO loop).
    #[serde(default)]
    pub quote_id: Option<uuid::Uuid>,
    /// Required documents for this HS prefix x lane.
    pub required: Vec<Value>,
    /// Documents the merchant has presented: [{doc, reference}].
    #[serde(default)]
    pub provided: Vec<Value>,
    #[serde(default)]
    pub merchant_id: String,
}

/// POST /api/v1/admin/keel/pos — create a PO behind the compliance
/// gate. Default-deny: the PO is created only when the gate passes;
/// the passing decision is linked as the audit trail.
pub async fn create_po(
    State(state): State<AppState>,
    Json(body): Json<CreatePoRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let lane = match body.lane.as_str() {
        "uk" => keel_compliance::matrix::Lane::Uk,
        "us" => keel_compliance::matrix::Lane::Us,
        "eu" => keel_compliance::matrix::Lane::Eu,
        other => {
            return Err(CoreError::BadRequest(format!(
                "unknown lane '{other}' (allowed: uk, us, eu)"
            )))
        }
    };
    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    // Quote→PO composition: a saved quote supplies the SKU dimensions.
    let (hs_code, units, unit_fob_minor) = match body.quote_id {
        Some(qid) => {
            let q = repo
                .get_quote(qid)
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
                .ok_or_else(|| CoreError::NotFound(format!("quote {qid} not found")))?;
            (q.hs_code, q.units as u64, q.unit_fob_minor as u64)
        }
        None => (body.hs_code.clone(), body.units, body.unit_fob_minor),
    };
    let matrix = build_matrix(&state, &hs_code, lane, &body.required).await?;
    let provided: Vec<keel_compliance::ProvidedDoc> = body
        .provided
        .iter()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .collect();

    let outcome = keel_compliance::evaluate(&matrix, &hs_code, lane, &provided);
    let outcome_str = match &outcome {
        keel_compliance::GateOutcome::Pass => "pass",
        keel_compliance::GateOutcome::Blocked { .. } => "blocked",
        keel_compliance::GateOutcome::Ungated => "ungated",
    };

    let merchant = if body.merchant_id.is_empty() {
        "admin"
    } else {
        &body.merchant_id
    };
    let missing_json = serde_json::to_value(&outcome).unwrap_or(json!(null));
    let provided_json = serde_json::to_value(&body.provided).unwrap_or(json!(null));
    let decision_id = repo
        .insert_gate_decision(
            merchant,
            &hs_code,
            &body.lane,
            outcome_str,
            Some(missing_json),
            Some(provided_json),
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    if !matches!(outcome, keel_compliance::GateOutcome::Pass) {
        return Err(CoreError::Validation(format!(
            "compliance gate {outcome_str}: PO rejected for {} on {}",
            hs_code, body.lane
        )));
    }

    let po = ecom_db::repositories::keel_repo::KeelPoRow {
        id: uuid::Uuid::new_v4(),
        merchant_id: merchant.to_string(),
        po_number: body.po_number.clone(),
        hs_code: hs_code.clone(),
        lane: body.lane.clone(),
        units: units as i64,
        unit_fob_minor: unit_fob_minor as i64,
        gate_decision_id: Some(decision_id),
        status: "gate_passed".into(),
        created_at: chrono::Utc::now(),
    };
    let po_id = repo.insert_po(&po).await.map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "po_id": po_id,
        "po_number": body.po_number,
        "hs_code": hs_code,
        "units": units,
        "from_quote": body.quote_id,
        "decision": "pass",
    }))))
}

/// GET /api/v1/admin/keel/pos — list POs (optionally per merchant).
#[derive(Debug, Deserialize)]
pub struct ListPosQuery {
    #[serde(default)]
    pub merchant_id: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

pub async fn list_pos(
    State(state): State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ListPosQuery>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let pos = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone())
        .list_pos(
            (!q.merchant_id.is_empty()).then_some(q.merchant_id.as_str()),
            q.limit.unwrap_or(50).clamp(1, 500),
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::to_value(pos).unwrap_or(json!([])),
    )))
}

// ── Compliance gate ──────────────────────────────────────────────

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
    /// Merchant identifier for the evidence log (defaults to "admin"
    /// until K5 supplies the real merchant identity).
    #[serde(default)]
    pub merchant_id: String,
}

/// POST /api/v1/admin/keel/compliance — gate evaluation + evidence log.
///
/// Evaluates the merchant's provided docs against the required docs,
/// persists the decision to the evidence log, and returns
/// Pass/Blocked with missing docs.
pub async fn compliance_check(
    State(state): State<AppState>,
    Json(body): Json<ComplianceCheckRequest>,
) -> Result<Json<ApiResponse<Value>>, CoreError> {
    let lane = match body.lane.as_str() {
        "uk" => keel_compliance::matrix::Lane::Uk,
        "us" => keel_compliance::matrix::Lane::Us,
        "eu" => keel_compliance::matrix::Lane::Eu,
        other => {
            return Err(CoreError::BadRequest(format!(
                "unknown lane '{other}' (allowed: uk, us, eu)"
            )))
        }
    };
    let matrix = build_matrix(&state, &body.hs_code, lane, &body.required).await?;
    let provided: Vec<keel_compliance::ProvidedDoc> = body
        .provided
        .iter()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .collect();

    let repo = ecom_db::repositories::keel_repo::KeelRepo::new(state.pool().clone());
    let outcome = keel_compliance::evaluate(&matrix, &body.hs_code, lane, &provided);

    // Persist the gate decision (evidence store).
    let merchant = if body.merchant_id.is_empty() {
        "admin"
    } else {
        &body.merchant_id
    };
    let outcome_str = match &outcome {
        keel_compliance::GateOutcome::Pass => "pass",
        keel_compliance::GateOutcome::Blocked { .. } => "blocked",
        keel_compliance::GateOutcome::Ungated => "ungated",
    };
    let missing_json = serde_json::to_value(&outcome).unwrap_or(json!(null));
    let provided_json = serde_json::to_value(&body.provided).unwrap_or(json!(null));
    repo.insert_gate_decision(
        merchant,
        &body.hs_code,
        &body.lane,
        outcome_str,
        Some(missing_json),
        Some(provided_json),
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::to_value(outcome).unwrap_or(json!({})),
    )))
}
