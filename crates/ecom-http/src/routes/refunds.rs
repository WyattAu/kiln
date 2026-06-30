use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::refund_repo::RefundRow;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn create_refund(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateRefundRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.refund_repo();
    let id = repo
        .create(body.order_id, body.payment_id, body.amount, &body.reason)
        .await?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"refund_id": id.to_string()}),
    )))
}

pub async fn process_refund(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.refund_repo();
    repo.mark_processing(id).await?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"processed": true}),
    )))
}

pub async fn refund_stats(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<RefundStatsResponse>>, CoreError> {
    let repo = state.refund_repo();
    let total_refunds = repo.count_all().await?;
    let total_amount = repo.sum_completed_amount().await?;
    let rows = repo.count_by_status().await?;

    let mut by_status = serde_json::json!({});
    for (status, count) in &rows {
        by_status[status] = serde_json::json!(count);
    }

    Ok(Json(ApiResponse::ok(RefundStatsResponse {
        total_refunds,
        total_amount,
        by_status,
    })))
}

pub async fn refunds_by_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<RefundRow>>>, CoreError> {
    let repo = state.refund_repo();
    let refunds = repo.list_by_order(order_id).await?;
    Ok(Json(ApiResponse::ok(refunds)))
}

#[derive(Debug, Serialize)]
pub struct RefundStatsResponse {
    pub total_refunds: i64,
    pub total_amount: Decimal,
    pub by_status: serde_json::Value,
}

#[derive(Debug, Deserialize)]
pub struct CreateRefundRequest {
    pub order_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub amount: Decimal,
    pub reason: String,
}
