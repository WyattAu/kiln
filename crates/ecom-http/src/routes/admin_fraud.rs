//! Admin fraud-review routes.
//!
//! - `GET  /api/v1/admin/fraud/pending` — list orders awaiting review.
//! - `GET  /api/v1/admin/fraud/{order_id}` — fraud detail for an order.
//! - `POST /api/v1/admin/fraud/{order_id}/resolve` — approve or reject.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::order_status::OrderStatus;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::fraud_repo::FraudScoreRow;
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ListParams {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// GET /api/v1/admin/fraud/pending
pub async fn list_pending(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListParams>,
) -> Result<Json<PaginatedResponse<FraudScoreRow>>, CoreError> {
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let limit = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));

    let (rows, total) = state.fraud_repo().list_pending_reviews(page, limit).await?;

    let pagination = PaginationParams {
        page: Some(u32::try_from(page).unwrap_or(1)),
        per_page: Some(u32::try_from(limit).unwrap_or(20)),
    };
    Ok(Json(PaginatedResponse::new(
        rows,
        u64::try_from(total).unwrap_or(0),
        &pagination,
    )))
}

/// GET /api/v1/admin/fraud/{order_id}
pub async fn get_fraud_detail(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<FraudScoreRow>>, CoreError> {
    let row = state
        .fraud_repo()
        .find_by_order(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No fraud assessment for this order".into()))?;
    Ok(Json(ApiResponse::ok(row)))
}

#[derive(Debug, Deserialize)]
pub struct ResolveRequest {
    pub decision: String,
    pub notes: Option<String>,
}

/// POST /api/v1/admin/fraud/{order_id}/resolve
pub async fn resolve_fraud(
    auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
    Json(body): Json<ResolveRequest>,
) -> Result<Json<ApiResponse<FraudScoreRow>>, CoreError> {
    if body.decision != "approved" && body.decision != "rejected" {
        return Err(CoreError::BadRequest(
            "Decision must be 'approved' or 'rejected'".into(),
        ));
    }

    let admin_id = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin ID".into()))?;

    let row = state
        .fraud_repo()
        .resolve(order_id, admin_id, &body.decision, body.notes.as_deref())
        .await?;

    // If rejected, cancel the order
    if body.decision == "rejected"
        && let Err(e) = state
            .order_repo()
            .update_status_checked(order_id, OrderStatus::Cancelled)
            .await
    {
        tracing::warn!(error = %e, order_id = %order_id, "Failed to cancel rejected order");
    }

    tracing::info!(
        order_id = %order_id,
        decision = %body.decision,
        "Fraud review resolved"
    );

    Ok(Json(ApiResponse::ok(row)))
}
