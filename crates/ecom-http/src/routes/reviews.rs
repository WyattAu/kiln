use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::review_repo::{
    CreateReview, ReviewFilters, ReviewRow, ReviewWithProduct,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, MaybeUser, RequireAdmin};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ReviewListParams {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct ReviewListResponse {
    pub reviews: Vec<ReviewRow>,
    pub average_rating: Decimal,
    pub total_reviews: u64,
    pub page: u32,
    pub per_page: u32,
}

/// GET /api/v1/products/:slug/reviews - list approved reviews for a product
pub async fn list_product_reviews(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(params): Query<ReviewListParams>,
) -> Result<Json<ApiResponse<ReviewListResponse>>, CoreError> {
    let repo = state.review_repo();
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));

    let product = repo
        .find_product_id_by_slug(&slug)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    let (reviews, total, average_rating) = repo.list_approved(product, page, per_page).await?;

    Ok(Json(ApiResponse::ok(ReviewListResponse {
        reviews,
        average_rating,
        total_reviews: total.cast_unsigned(),
        page: params.page.unwrap_or(1).max(1),
        per_page: params.per_page.unwrap_or(20).clamp(1, 100),
    })))
}

#[derive(Debug, Deserialize)]
pub struct SubmitReviewRequest {
    pub rating: i32,
    pub title: Option<String>,
    pub body: Option<String>,
    pub images: Option<Vec<String>>,
    /// Order secure token — alternative auth for unauthenticated users.
    /// Validated against the order identified by the path param.
    pub order_token: Option<Uuid>,
    /// Review ticket from `POST /orders/review-ticket` — action-scoped,
    /// order-scoped, 1-hour guest credential for the PDP write flow.
    pub review_ticket: Option<String>,
}

/// POST /api/v1/orders/:id/review - submit a review for an order.
///
/// Checks for verified purchase by validating the order belongs to the user
/// and has a completed status before allowing the review.
pub async fn submit_review(
    auth: MaybeUser,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
    Json(body): Json<SubmitReviewRequest>,
) -> Result<Json<ApiResponse<ReviewRow>>, CoreError> {
    if body.rating < 1 || body.rating > 5 {
        return Err(CoreError::BadRequest(
            "Rating must be between 1 and 5".into(),
        ));
    }

    // Resolve identity: JWT auth, review ticket, or order token fallback
    let user_uuid: Option<Uuid> = if let Some(user) = auth.0 {
        Some(
            Uuid::parse_str(&user.user_id)
                .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?,
        )
    } else if let Some(ticket) = body.review_ticket.as_deref() {
        let claims = ecom_auth::validate_review_ticket(ticket, &state.token_secrets().session)?;
        let ticket_order = Uuid::parse_str(&claims.sub).map_err(|_| CoreError::Unauthorized)?;
        if ticket_order != order_id {
            return Err(CoreError::Unauthorized);
        }
        None
    } else {
        let token = body.order_token.ok_or(CoreError::Unauthorized)?;
        let order_repo = state.order_repo();
        let order = order_repo
            .find_by_token(token)
            .await?
            .ok_or(CoreError::Unauthorized)?;
        if order.id != order_id {
            return Err(CoreError::Unauthorized);
        }
        None
    };

    let repo = state.review_repo();

    // Verify order is completed
    let order = repo
        .get_order_for_review(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    // IDOR guard: an authenticated user may only review THEIR OWN order.
    // (Guests authenticate via the order token checked above.)
    if let (Some(reviewer), Some(owner)) = (
        user_uuid,
        state
            .order_repo()
            .find_by_id(order_id)
            .await?
            .and_then(|o| o.user_id),
    ) && reviewer != owner
    {
        return Err(CoreError::Forbidden(
            "You can only review your own orders".into(),
        ));
    }

    // Food-ops orders terminate at collected/ready_for_collection, not at
    // delivered/shipped — both count as completed experiences.
    let completed = matches!(
        order.1.as_str(),
        "delivered" | "shipped" | "paid" | "collected" | "ready_for_collection"
    );
    if !completed {
        return Err(CoreError::BadRequest(
            "Order must be completed before reviewing".into(),
        ));
    }

    // Get the product from order items
    let items = repo.get_order_variant_ids(order_id).await?;

    if items.is_empty() {
        return Err(CoreError::BadRequest("Order has no items".into()));
    }

    // Get the product_id from the first variant
    let product_id: Uuid = repo.get_product_id_for_variant(items[0]).await?;

    // Check for duplicate (skipped for anonymous order-token reviews)
    if let Some(uid) = user_uuid {
        let existing = repo.find_existing_review(product_id, order_id, uid).await?;
        if existing.is_some() {
            return Err(CoreError::Conflict(
                "You have already reviewed this product for this order".into(),
            ));
        }
    }

    let images_value = body
        .images
        .map(|imgs| serde_json::to_value(imgs).unwrap_or_else(|_| serde_json::json!([])));

    let review = repo
        .create(
            user_uuid,
            CreateReview {
                product_id,
                order_id: Some(order_id),
                rating: body.rating,
                title: body.title,
                body: body.body,
                images: images_value,
            },
        )
        .await?;

    // Mark as verified purchase since the order was validated
    let review = repo
        .mark_verified_purchase(review.id, order_id)
        .await
        .unwrap_or(review);

    Ok(Json(ApiResponse::ok(review)))
}

/// `GET /api/v1/vendors/{slug}/reviews` — approved reviews across a
/// vendor's products (newest first), with the vendor rollup attached.
pub async fn list_vendor_reviews(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    Query(params): Query<ReviewListParams>,
) -> Result<Json<ApiResponse<VendorReviewsResponse>>, CoreError> {
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(10).clamp(1, 50));

    let vendor = state
        .vendor_repo()
        .by_slug(&slug)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;

    let repo = state.review_repo();
    let rows = repo
        .list_vendor_reviews(vendor.id, per_page, (page - 1) * per_page)
        .await?;
    let (count, average) = repo.vendor_rollup(vendor.id).await?;

    Ok(Json(ApiResponse::ok(VendorReviewsResponse {
        count,
        average_rating: average,
        page,
        per_page,
        reviews: rows,
    })))
}

/// Vendor review rollup + list envelope.
#[derive(Debug, Serialize)]
pub struct VendorReviewsResponse {
    pub count: i64,
    pub average_rating: rust_decimal::Decimal,
    pub page: i64,
    pub per_page: i64,
    pub reviews: Vec<ecom_db::repositories::review_repo::ReviewWithProduct>,
}

/// POST /api/v1/reviews/:id/helpful - upvote a review as helpful.
///
/// Public endpoint (anonymous votes are legitimate), so ballots dedupe on a
/// voter key: the authenticated user id when a session is present, else a
/// stable hash of (client ip, user agent). Repeat ballots are idempotent —
/// the count only moves on a voter's first vote.
pub async fn mark_review_helpful(
    State(state): State<AppState>,
    MaybeUser(user): MaybeUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<ReviewRow>>, CoreError> {
    let repo = state.review_repo();
    let review = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Review not found".into()))?;

    if !review.is_approved {
        return Err(CoreError::BadRequest(
            "Cannot vote on unapproved reviews".into(),
        ));
    }

    let voter_key = helpful_voter_key(user.as_ref(), &headers);
    let (updated, _) = repo.vote_helpful(id, &voter_key).await?;
    Ok(Json(ApiResponse::ok(updated)))
}

/// Stable per-voter dedupe key: authenticated users get their user id;
/// anonymous voters get a truncated hash of (client ip, user agent) — the
/// same signals the public rate limiter trusts (CF-Connecting-IP at the
/// edge, X-Forwarded-For behind it).
fn helpful_voter_key(user: Option<&AuthUser>, headers: &HeaderMap) -> String {
    if let Some(u) = user {
        return format!("u:{}", u.user_id);
    }
    let ip = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .or_else(|| {
            headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next().map(str::trim).map(str::to_owned))
        })
        .unwrap_or_else(|| "unknown".to_owned());
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let digest = Sha256::digest(format!("{ip}|{ua}"));
    format!("a:{}", hex::encode(&digest[..16]))
}

/// GET /api/v1/admin/reviews - list all reviews (admin)
pub async fn list_all_reviews(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(filters): Query<ReviewFilters>,
) -> Result<Json<PaginatedResponse<ReviewWithProduct>>, CoreError> {
    let repo = state.review_repo();
    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(20).clamp(1, 100);
    let (reviews, total) = repo.list_all(&filters).await?;
    let params = PaginationParams {
        page: Some(page),
        per_page: Some(per_page),
    };
    Ok(Json(PaginatedResponse::new(
        reviews,
        total.cast_unsigned(),
        &params,
    )))
}

/// PUT /api/v1/admin/reviews/:id/approve - approve a review (admin)
pub async fn approve_review(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<ReviewRow>>, CoreError> {
    let repo = state.review_repo();
    let review = repo.approve(id).await?;
    Ok(Json(ApiResponse::ok(review)))
}

/// DELETE /api/v1/admin/reviews/:id - delete a review (admin)
pub async fn delete_review(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.review_repo();
    let deleted = repo.delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Review not found".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

/// POST /api/v1/admin/reviews/:id/respond - admin response to a review.
pub async fn admin_respond_to_review(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<AdminRespondRequest>,
) -> Result<Json<ApiResponse<ReviewRow>>, CoreError> {
    let repo = state.review_repo();
    let review = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Review not found".into()))?;

    if !review.is_approved {
        return Err(CoreError::BadRequest(
            "Cannot respond to unapproved reviews".into(),
        ));
    }

    let updated = repo.admin_respond(id, &body.response).await?;
    Ok(Json(ApiResponse::ok(updated)))
}

#[derive(Debug, Deserialize)]
pub struct AdminRespondRequest {
    pub response: String,
}

/// GET /api/v1/admin/reviews/pending - list reviews pending moderation.
pub async fn list_pending_reviews(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Query(params): Query<ReviewListParams>,
) -> Result<Json<ApiResponse<(Vec<ReviewWithProduct>, i64)>>, CoreError> {
    let repo = state.review_repo();
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));
    let (reviews, total) = repo.get_pending_reviews(page, per_page).await?;
    Ok(Json(ApiResponse::ok((reviews, total))))
}

/// GET /api/v1/admin/reviews/stats - overall review statistics.
pub async fn review_stats(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<ecom_db::repositories::review_repo::GlobalReviewStats>>, CoreError> {
    let repo = state.review_repo();
    let global_stats = repo.get_review_stats().await?;
    Ok(Json(ApiResponse::ok(global_stats)))
}
