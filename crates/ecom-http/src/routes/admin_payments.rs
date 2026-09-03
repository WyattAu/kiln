use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ListPaymentsQuery {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    /// Exclude payments for internal/test orders (order emails ending in
    /// `@kingstonpeptides.com`, `@test.com`, or `@t.local` synthetic test
    /// domains).
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

pub async fn list_payments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListPaymentsQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let page = params.page.unwrap_or(1).max(1);
    let per_page = params.per_page.unwrap_or(20).clamp(1, 100);
    let limit = i64::from(per_page);
    let offset = i64::from(page.saturating_sub(1)) * i64::from(per_page);
    let exclude = params.exclude_test.unwrap_or(false);
    let rows = state
        .payment_repo()
        .list_combined(limit, offset, exclude)
        .await?;
    let total = state.payment_repo().count_combined(exclude).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "payments": rows,
        "page": page,
        "per_page": per_page,
        "total": total,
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
    let completed_amount = s.crypto_completed_amount + s.gc_confirmed_amount;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "total_count": total,
        "pending_count": pending,
        "completed_count": completed,
        "expired_count": s.expired,
        // Money sums (Decimal → JSON string, render verbatim; never f64).
        "completed_amount": completed_amount.to_string(),
        "crypto_completed_amount": s.crypto_completed_amount.to_string(),
        "gc_confirmed_amount": s.gc_confirmed_amount.to_string(),
    }))))
}
