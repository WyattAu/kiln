use axum::Json;
use axum::extract::{Path, State};
use uuid::Uuid;

use crate::middleware::auth::{RequireAdmin, RequireAdminOrManager};
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError};

use ecom_db::repositories::workflow_repo;

// ── Workflow Rules ───────────────────────────────────────────────

pub async fn list_workflow_rules(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<workflow_repo::WorkflowRuleRow>>>, CoreError> {
    let rules = state
        .workflow_repo()
        .list_rules()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rules)))
}

pub async fn create_workflow_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<workflow_repo::CreateWorkflowRule>,
) -> Result<Json<ApiResponse<workflow_repo::WorkflowRuleRow>>, CoreError> {
    let rule = state
        .workflow_repo()
        .create_rule(&body, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rule)))
}

pub async fn update_workflow_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<workflow_repo::UpdateWorkflowRule>,
) -> Result<Json<ApiResponse<workflow_repo::WorkflowRuleRow>>, CoreError> {
    let rule = state
        .workflow_repo()
        .update_rule(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rule)))
}

pub async fn delete_workflow_rule(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<bool>>, CoreError> {
    state
        .workflow_repo()
        .delete_rule(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(true)))
}

// ── Workflow Executions ──────────────────────────────────────────

pub async fn list_workflow_executions(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let (items, total) = state
        .workflow_repo()
        .list_executions(50, 0)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
    }))))
}
