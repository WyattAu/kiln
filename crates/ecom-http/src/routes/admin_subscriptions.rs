use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::subscription_repo::{
    SubscriptionCycleRow, SubscriptionFilters, SubscriptionRow,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_subscriptions(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(filters): Query<SubscriptionFilters>,
) -> Result<Json<PaginatedResponse<SubscriptionRow>>, CoreError> {
    let repo = state.subscription_repo();
    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(20).clamp(1, 100);
    let (subscriptions, total) = repo.list(&filters).await?;
    let params = PaginationParams {
        page: Some(page),
        per_page: Some(per_page),
    };
    Ok(Json(PaginatedResponse::new(
        subscriptions,
        total.cast_unsigned(),
        &params,
    )))
}

pub async fn get_subscription(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<SubscriptionWithCycles>>, CoreError> {
    let repo = state.subscription_repo();
    let subscription = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;
    let cycles = repo.get_cycles(id).await?;
    Ok(Json(ApiResponse::ok(SubscriptionWithCycles {
        subscription,
        cycles,
    })))
}

pub async fn update_subscription_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let repo = state.subscription_repo();
    repo.find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    match body.status.as_str() {
        "active" | "paused" | "cancelled" | "expired" | "past_due" => {}
        _ => {
            return Err(CoreError::BadRequest(format!(
                "Invalid status: {}",
                body.status
            )));
        }
    }

    let updated = repo.update_status(id, &body.status).await?;
    Ok(Json(ApiResponse::ok(updated)))
}

pub async fn pause_subscription(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<PauseRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let repo = state.subscription_repo();
    repo.find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    let paused_until = body
        .paused_until
        .ok_or_else(|| CoreError::BadRequest("paused_until is required".into()))?;
    let updated = repo.pause(id, paused_until).await?;
    Ok(Json(ApiResponse::ok(updated)))
}

pub async fn cancel_subscription(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let repo = state.subscription_repo();
    repo.find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    let updated = repo.cancel(id).await?;
    Ok(Json(ApiResponse::ok(updated)))
}

/// PATCH /admin/subscriptions/:id/details — update quantity, cadence, or price.
pub async fn update_subscription_details(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateDetailsRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    // Apply provided overrides, falling back to current values.
    let quantity = body.quantity.unwrap_or(sub.quantity);
    let cadence_days = body.cadence_days.unwrap_or(sub.cadence_days);
    let price_locked = body.price_locked.unwrap_or(sub.price_locked);

    if quantity < 1 {
        return Err(CoreError::Validation("Quantity must be at least 1".into()));
    }
    if !(7..=365).contains(&cadence_days) {
        return Err(CoreError::Validation(
            "Cadence must be between 7 and 365 days".into(),
        ));
    }

    let updated = repo
        .update_details(id, quantity, cadence_days, price_locked)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to update subscription: {e}")))?;

    tracing::info!(
        subscription_id = %id,
        quantity,
        cadence_days,
        price_locked = ?price_locked,
        "Admin updated subscription details"
    );

    Ok(Json(ApiResponse::ok(updated)))
}

/// POST /admin/subscriptions/:id/trigger-billing — force next billing cycle now.
pub async fn trigger_billing(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    if sub.status != "active" && sub.status != "past_due" {
        return Err(CoreError::BadRequest(
            "Can only trigger billing for active or past_due subscriptions".into(),
        ));
    }

    repo.trigger_billing(id)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to trigger billing: {e}")))?;

    tracing::info!(subscription_id = %id, "Admin triggered billing cycle");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Billing triggered — worker will process on next tick",
        "subscription_id": id,
    }))))
}

#[derive(Debug, Serialize)]
pub struct SubscriptionWithCycles {
    pub subscription: SubscriptionRow,
    pub cycles: Vec<SubscriptionCycleRow>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub status: String,
}

#[derive(Debug, Deserialize)]
pub struct PauseRequest {
    pub paused_until: Option<chrono::DateTime<chrono::Utc>>,
}

/// Request body for updating subscription details (admin override).
#[derive(Debug, Deserialize)]
pub struct UpdateDetailsRequest {
    /// New quantity (1+). If omitted, keeps current.
    pub quantity: Option<i32>,
    /// New cadence in days (7-365). If omitted, keeps current.
    pub cadence_days: Option<i32>,
    /// New locked price. If omitted, keeps current.
    pub price_locked: Option<rust_decimal::Decimal>,
}
