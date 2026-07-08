//! Admin routes for bulk pricing tiers and customer groups.
//!
//! Tier Pricing:
//! - `GET    /api/v1/admin/products/{id}/tiers` — list tiers for product
//! - `POST   /api/v1/admin/products/{id}/tiers` — create tier
//! - `DELETE /api/v1/admin/tiers/{id}` — deactivate tier
//!
//! Customer Groups:
//! - `GET    /api/v1/admin/groups` — list all groups
//! - `POST   /api/v1/admin/groups` — create group
//! - `DELETE /api/v1/admin/groups/{id}` — delete group
//! - `POST   /api/v1/admin/groups/{id}/assign` — assign user to group

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::{
    customer_group_repo::{CreateGroup, UpdateGroup},
    tier_pricing_repo::CreateTierPricing,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

// ── Tier Pricing ───────────────────────────────────────────────────

/// GET /api/v1/admin/products/{id}/tiers
pub async fn list_tiers(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
) -> Result<
    Json<ApiResponse<Vec<ecom_db::repositories::tier_pricing_repo::TierPricingRow>>>,
    CoreError,
> {
    let tiers = state.tier_pricing().list_for_product(product_id).await?;
    Ok(Json(ApiResponse::ok(tiers)))
}

/// POST /api/v1/admin/products/{id}/tiers
pub async fn create_tier(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
    Json(mut body): Json<CreateTierPricing>,
) -> Result<Json<ApiResponse<ecom_db::repositories::tier_pricing_repo::TierPricingRow>>, CoreError>
{
    body.product_id = product_id;
    let tier = state.tier_pricing().create(body).await?;
    tracing::info!(product_id = %product_id, tier_id = %tier.id, "Pricing tier created");
    Ok(Json(ApiResponse::ok(tier)))
}

/// DELETE /api/v1/admin/tiers/{id}
pub async fn delete_tier(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let deleted = state.tier_pricing().delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Tier not found".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

// ── Customer Groups ────────────────────────────────────────────────

/// GET /api/v1/admin/groups
pub async fn list_groups(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<
    Json<ApiResponse<Vec<ecom_db::repositories::customer_group_repo::CustomerGroupRow>>>,
    CoreError,
> {
    let groups = state.customer_groups().list_all().await?;
    Ok(Json(ApiResponse::ok(groups)))
}

/// POST /api/v1/admin/groups
pub async fn create_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateGroup>,
) -> Result<
    Json<ApiResponse<ecom_db::repositories::customer_group_repo::CustomerGroupRow>>,
    CoreError,
> {
    let group = state.customer_groups().create(body).await?;
    tracing::info!(group_id = %group.id, name = %group.name, "Customer group created");
    Ok(Json(ApiResponse::ok(group)))
}

/// PATCH /api/v1/admin/groups/{id} — update a customer group.
pub async fn update_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateGroup>,
) -> Result<
    Json<ApiResponse<ecom_db::repositories::customer_group_repo::CustomerGroupRow>>,
    CoreError,
> {
    let group = state.customer_groups().update(id, body).await?;
    tracing::info!(group_id = %id, "Customer group updated");
    Ok(Json(ApiResponse::ok(group)))
}

/// DELETE /api/v1/admin/groups/{id}
pub async fn delete_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let deleted = state.customer_groups().delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Group not found".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

#[derive(Debug, Deserialize)]
pub struct AssignRequest {
    pub user_id: Uuid,
}

/// POST /api/v1/admin/groups/{id}/assign
pub async fn assign_to_group(
    auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(group_id): Path<Uuid>,
    Json(body): Json<AssignRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let admin_id = Uuid::parse_str(&auth.0.user_id)
        .map_err(|_| CoreError::BadRequest("Invalid admin ID".into()))?;

    state
        .customer_groups()
        .assign_user(body.user_id, group_id, admin_id)
        .await?;

    tracing::info!(user_id = %body.user_id, group_id = %group_id, "User assigned to group");
    Ok(Json(ApiResponse::ok(serde_json::json!({"assigned": true}))))
}
