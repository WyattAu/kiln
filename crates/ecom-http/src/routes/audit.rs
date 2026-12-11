use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError, PaginationParams};
use serde::Deserialize;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Deserialize, Default)]
pub struct AuditQuery {
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub per_page: Option<u32>,
    /// Filter by entity type (e.g. "batch").
    pub entity_type: Option<String>,
    /// Filter by entity id (UUID string).
    pub entity_id: Option<String>,
}

pub async fn list_audit(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.audit_repo();
    let pagination = PaginationParams {
        page: q.page,
        per_page: q.per_page,
    };
    let limit = i64::from(pagination.per_page());
    let offset = pagination.offset().cast_signed();
    let rows = repo
        .list(
            limit,
            offset,
            q.entity_type.as_deref(),
            q.entity_id.as_deref(),
        )
        .await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"entries": rows}))))
}
