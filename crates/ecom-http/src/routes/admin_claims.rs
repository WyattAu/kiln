//! Admin shipping-claims endpoints.
//!
//! Insurance claims are raised when an insured order exceeds its zone
//! business-day guarantee measured after dispatch (UK > `10`, EU > `12`, `RoW` > `14`).
//! Admins raise a claim
//! from an order (recording the customer's chosen remedy from emailing
//! `info@`), then resolve it with the executed remedy — full refund or
//! reshipment — or deny it. See [`shipping_claims`] migration.

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::claim_repo::ShippingClaimRow;
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// `GET /api/v1/admin/claims` — list claims, optionally filtered by status.
pub async fn list_claims(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListClaimsQuery>,
) -> Result<Json<ApiResponse<Vec<ShippingClaimRow>>>, CoreError> {
    let claims = state.claim_repo().list(params.status.as_deref()).await?;
    Ok(Json(ApiResponse::ok(claims)))
}

/// `GET /api/v1/admin/orders/{order_id}/claims` — claims for one order.
pub async fn claims_by_order(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<ShippingClaimRow>>>, CoreError> {
    let claims = state.claim_repo().list_by_order(order_id).await?;
    Ok(Json(ApiResponse::ok(claims)))
}

/// `POST /api/v1/admin/claims` — raise a claim for an insured order.
pub async fn create_claim(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateClaimRequest>,
) -> Result<Json<ApiResponse<ShippingClaimRow>>, CoreError> {
    // The order must exist, be insured, and not already have an open claim.
    let order = state
        .order_repo()
        .find_by_id(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if !order.insurance_enabled {
        return Err(CoreError::BadRequest(
            "Order does not have shipping insurance".into(),
        ));
    }
    if state
        .claim_repo()
        .count_open_for_order(body.order_id)
        .await?
        > 0
    {
        return Err(CoreError::BadRequest(
            "Order already has an open claim".into(),
        ));
    }

    let requested_remedy = validate_remedy(body.requested_remedy.as_deref())?;
    let claim = state
        .claim_repo()
        .create(
            body.order_id,
            "late_delivery",
            requested_remedy,
            body.business_days_delayed,
            body.delay_threshold_bd,
            &body.created_by,
        )
        .await?;
    Ok(Json(ApiResponse::ok(claim)))
}

/// `POST /api/v1/admin/claims/{id}/resolve` — resolve an open claim.
///
/// `remedy` is the executed outcome: `refund` (full amount via refund
/// pipeline), `reship` (free replacement order), or `denied`.
pub async fn resolve_claim(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ResolveClaimRequest>,
) -> Result<Json<ApiResponse<ShippingClaimRow>>, CoreError> {
    if !matches!(body.remedy.as_str(), "refund" | "reship" | "denied") {
        return Err(CoreError::BadRequest(
            "remedy must be one of: refund, reship, denied".into(),
        ));
    }

    let claim = state
        .claim_repo()
        .resolve(
            id,
            &body.remedy,
            body.resolution_note.as_deref(),
            &body.resolved_by,
        )
        .await?
        .ok_or_else(|| CoreError::NotFound("Open claim not found".into()))?;
    Ok(Json(ApiResponse::ok(claim)))
}

/// `GET /api/v1/admin/claims/{id}` — single claim detail.
pub async fn get_claim(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<ShippingClaimRow>>, CoreError> {
    let claim = state
        .claim_repo()
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Claim not found".into()))?;
    Ok(Json(ApiResponse::ok(claim)))
}

/// Validate a requested remedy value (`refund`|`reship`), if supplied.
fn validate_remedy(remedy: Option<&str>) -> Result<Option<&str>, CoreError> {
    match remedy {
        Some("refund" | "reship") | None => Ok(remedy),
        Some(other) => Err(CoreError::BadRequest(format!(
            "Invalid requested_remedy: `{other}`. Must be one of: refund, reship"
        ))),
    }
}

#[derive(Debug, Deserialize)]
pub struct ListClaimsQuery {
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateClaimRequest {
    pub order_id: Uuid,
    /// Customer's chosen remedy (`refund`|`reship`) as relayed via `info@`.
    #[serde(default)]
    pub requested_remedy: Option<String>,
    /// Business days the delivery was delayed by (per the business-day clock).
    pub business_days_delayed: i32,
    /// The zone threshold the delay was measured against (8 or 12).
    pub delay_threshold_bd: i32,
    /// Admin/email identifier who raised the claim.
    pub created_by: String,
}

#[derive(Debug, Deserialize)]
pub struct ResolveClaimRequest {
    /// Executed remedy: `refund` | `reship` | `denied`.
    pub remedy: String,
    #[serde(default)]
    pub resolution_note: Option<String>,
    /// Admin identifier who resolved the claim.
    pub resolved_by: String,
}
