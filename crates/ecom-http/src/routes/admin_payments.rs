use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_payments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(params.per_page());
    let offset = params.offset().cast_signed();
    let rows = state.payment_repo().list_combined(limit, offset).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "payments": rows,
        "page": params.page(),
        "per_page": params.per_page(),
    }))))
}

pub async fn pending_payments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rows = state.payment_repo().list_pending_combined().await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({"payments": rows}))))
}

pub async fn payment_stats(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let s = state.payment_repo().stats().await?;

    let total = s.crypto_total + s.gc_total;
    let pending = s.crypto_pending + s.gc_pending;
    let completed = s.crypto_confirmed + s.gc_confirmed;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "total": total,
        "total_count": total,
        "pending": pending,
        "pending_count": pending,
        "completed": completed,
        "confirmed_count": completed,
        "expired": s.expired,
    }))))
}
