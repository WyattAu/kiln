//! Marketplace vendor endpoints.
//!
//! Admin: full vendor CRUD. Public: active-vendor listing + by-slug
//! lookup (restaurant discovery / restaurant pages).

use axum::{
    Json,
    extract::{Path, Query, State},
};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, pagination::PaginationParams};
use ecom_db::repositories::vendor_repo::{CreateVendor, UpdateVendor, VendorRepo};
use uuid::Uuid;

use crate::state::AppState;

/// `GET /api/v1/vendors` — public directory of active vendors.
pub async fn list_public(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::vendor_repo::VendorRow>>>, CoreError> {
    let vendors = VendorRepo::new(state.pool().clone())
        .list(Some("active"))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        vendors.into_iter().map(|s| s.vendor).collect(),
    )))
}

/// `GET /api/v1/vendors/{slug}` — public restaurant lookup.
pub async fn get_by_slug(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    let vendor = VendorRepo::new(state.pool().clone())
        .by_slug(&slug)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

/// `GET /api/v1/admin/vendors` — full list with aggregates.
pub async fn admin_list(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Query(params): Query<PaginationParams>,
) -> Result<Json<PaginatedResponse<ecom_db::repositories::vendor_repo::VendorSummary>>, CoreError> {
    let rows = VendorRepo::new(state.pool().clone())
        .list(None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let total = rows.len() as u64;
    Ok(Json(PaginatedResponse::new(rows, total, &params)))
}

/// `POST /api/v1/admin/vendors` — onboard a vendor.
pub async fn admin_create(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Json(body): Json<CreateVendor>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    if body.name.trim().is_empty() || body.slug.trim().is_empty() {
        return Err(CoreError::BadRequest("name and slug are required".into()));
    }
    let vendor = VendorRepo::new(state.pool().clone())
        .create(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

/// `PATCH /api/v1/admin/vendors/{id}` — patch a vendor.
pub async fn admin_update(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateVendor>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    let vendor = VendorRepo::new(state.pool().clone())
        .update(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}
