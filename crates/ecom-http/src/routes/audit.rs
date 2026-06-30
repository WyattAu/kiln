use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_audit(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.audit_repo();
    let limit = i64::from(params.per_page());
    let offset = params.offset().cast_signed();
    let rows = repo.list(limit, offset).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"entries": rows}))))
}
