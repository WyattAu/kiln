use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use crate::middleware::auth::{RequireAdmin, RequireAdminOrManager};
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use ecom_db::repositories::alert_repo;

// ── Alert Rules ──────────────────────────────────────────────────

pub async fn list_alert_rules(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<alert_repo::AlertRuleRow>>>, CoreError> {
    let rules = state
        .alert_repo()
        .list_rules()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rules)))
}

pub async fn create_alert_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<alert_repo::CreateAlertRule>,
) -> Result<Json<ApiResponse<alert_repo::AlertRuleRow>>, CoreError> {
    let rule = state
        .alert_repo()
        .create_rule(&body, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rule)))
}

pub async fn update_alert_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<alert_repo::UpdateAlertRule>,
) -> Result<Json<ApiResponse<alert_repo::AlertRuleRow>>, CoreError> {
    let rule = state
        .alert_repo()
        .update_rule(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rule)))
}

pub async fn delete_alert_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .alert_repo()
        .delete_rule(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

// ── Alert History ────────────────────────────────────────────────

pub async fn list_alert_history(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .alert_repo()
        .list_history(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
    }))))
}
