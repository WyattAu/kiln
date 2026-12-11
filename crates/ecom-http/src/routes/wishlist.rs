//! Wishlist routes (customer-authenticated).
//!
//! - `GET    /api/v1/wishlist` — list user's wishlist items.
//! - `POST   /api/v1/wishlist/{product_id}` — add a product.
//! - `DELETE /api/v1/wishlist/{product_id}` — remove a product.
//! - `DELETE /api/v1/wishlist` — clear all items.
//! - `GET    /api/v1/wishlist/count` — item count (lightweight for badges).
//! - `GET    /api/v1/wishlist/contains/{product_id}` — check membership.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Serialize;
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// Parse the string user-id from the JWT into a `Uuid`.
fn parse_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.user_id).map_err(|_| CoreError::BadRequest("Invalid user ID".into()))
}

/// Response for the list endpoint.
#[derive(Debug, Serialize)]
pub struct WishlistResponse {
    pub items: Vec<ecom_db::repositories::wishlist_repo::WishlistItemRow>,
    pub count: i64,
}

/// Response for the count endpoint.
#[derive(Debug, Serialize)]
pub struct WishlistCountResponse {
    pub count: i64,
}

/// Response for the contains endpoint.
#[derive(Debug, Serialize)]
pub struct WishlistContainsResponse {
    pub contains: bool,
}

/// Response for add/remove operations.
#[derive(Debug, Serialize)]
pub struct WishlistActionResponse {
    pub success: bool,
}

/// GET /api/v1/wishlist — list the authenticated user's wishlist.
pub async fn list_wishlist(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<WishlistResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let repo = state.wishlist_repo();
    let items = repo.list_by_user(user_id).await?;
    let count = i64::try_from(items.len()).unwrap_or(0);
    Ok(Json(ApiResponse::ok(WishlistResponse { items, count })))
}

/// POST /api/v1/wishlist/{product_id} — add a product to the wishlist.
pub async fn add_to_wishlist(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<WishlistActionResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;

    // Verify the product exists and is active
    let product = state
        .product_repo()
        .find_by_id(product_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;
    if !product.is_active {
        return Err(CoreError::BadRequest(
            "Cannot add inactive product to wishlist".into(),
        ));
    }

    let added = state.wishlist_repo().add(user_id, product_id).await?;
    Ok(Json(ApiResponse::ok(WishlistActionResponse {
        success: added,
    })))
}

/// DELETE /api/v1/wishlist/{product_id} — remove a product from the wishlist.
pub async fn remove_from_wishlist(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<WishlistActionResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let removed = state.wishlist_repo().remove(user_id, product_id).await?;
    Ok(Json(ApiResponse::ok(WishlistActionResponse {
        success: removed,
    })))
}

/// DELETE /api/v1/wishlist — clear all wishlist items.
pub async fn clear_wishlist(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<WishlistActionResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    state.wishlist_repo().clear(user_id).await?;
    Ok(Json(ApiResponse::ok(WishlistActionResponse {
        success: true,
    })))
}

/// GET /api/v1/wishlist/count — lightweight count for UI badges.
pub async fn wishlist_count(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<WishlistCountResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let count = state.wishlist_repo().count(user_id).await?;
    Ok(Json(ApiResponse::ok(WishlistCountResponse { count })))
}

/// GET /api/v1/wishlist/contains/{product_id} — check if product is in wishlist.
pub async fn wishlist_contains(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<WishlistContainsResponse>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let contains = state.wishlist_repo().contains(user_id, product_id).await?;
    Ok(Json(ApiResponse::ok(WishlistContainsResponse { contains })))
}
