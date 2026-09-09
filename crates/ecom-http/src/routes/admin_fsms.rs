//! FSMS routine + exception log surfaces (food-safety evidence).
//!
//! Kitchen staff (manager role, same as order status updates) record
//! operational attestations — handovers with probe temps, transport
//! legs, cleaning sign-offs, complaints. Admins read newest-first with
//! an optional kind filter; the exceptions feed (`fsms_exceptions`,
//! door faults / temp excursions) reads alongside.

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::fsms_repo::{FsmsEvent, RoutineKind};

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateFsmsLog {
    /// One of: `handover`, `transport`, `probe_temp`, `cleaning`, `complaint`.
    pub kind: String,
    pub locker_site_id: Option<Uuid>,
    pub vendor_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    pub door_label: Option<String>,
    pub zone: Option<String>,
    pub observed_celsius: Option<rust_decimal::Decimal>,
    pub detail: String,
    /// Who signed the attestation; defaults to the caller's user id.
    pub recorded_by: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FsmsLogRow {
    pub id: Uuid,
    pub kind: String,
    pub vendor_id: Option<Uuid>,
    pub zone: Option<String>,
    pub observed_celsius: Option<rust_decimal::Decimal>,
    pub detail: String,
    pub recorded_by: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// `POST /api/v1/admin/fsms/logs` — record a routine attestation.
/// Kitchen or admin auth (manager role and up).
pub async fn create_log(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateFsmsLog>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let kind = match body.kind.as_str() {
        "handover" => RoutineKind::Handover,
        "transport" => RoutineKind::Transport,
        "probe_temp" => RoutineKind::ProbeTemp,
        "cleaning" => RoutineKind::Cleaning,
        "complaint" => RoutineKind::Complaint,
        other => {
            return Err(CoreError::BadRequest(format!(
                "unknown FSMS log kind: {other} (handover|transport|probe_temp|cleaning|complaint)"
            )));
        }
    };
    if body.detail.trim().is_empty() {
        return Err(CoreError::BadRequest("detail is required".into()));
    }
    let rows = ecom_db::repositories::fsms_repo::record_routine(
        state.pool(),
        kind,
        FsmsEvent {
            locker_site_id: body.locker_site_id,
            vendor_id: body.vendor_id,
            door_label: body.door_label,
            zone: body.zone,
            observed_celsius: body.observed_celsius,
            detail: body.detail.trim().to_string(),
            order_id: body.order_id,
            recorded_by: body.recorded_by,
        },
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"recorded": rows}))))
}

/// `GET /api/v1/admin/fsms/logs?kind=&limit=&offset=` — newest first.
pub async fn list_logs(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<Vec<FsmsLogRow>>>, CoreError> {
    let kind = params.get("kind").map(String::as_str).filter(|s| {
        matches!(
            *s,
            "handover" | "transport" | "probe_temp" | "cleaning" | "complaint"
        )
    });
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .map_or(50, |n| n.clamp(1, 200));
    let offset = params
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .map_or(0, |n| n.max(0));
    let rows = ecom_db::repositories::fsms_repo::list_routine(state.pool(), kind, limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .into_iter()
        .map(
            |(id, kind, vendor_id, zone, observed_celsius, detail, recorded_by, created_at)| {
                FsmsLogRow {
                    id,
                    kind,
                    vendor_id,
                    zone,
                    observed_celsius,
                    detail,
                    recorded_by,
                    created_at,
                }
            },
        )
        .collect();
    Ok(Json(ApiResponse::ok(rows)))
}
