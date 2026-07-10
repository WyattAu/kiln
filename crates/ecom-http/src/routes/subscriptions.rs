//! Customer-facing subscription endpoints.
//!
//! Authenticated users can list their own subscriptions and manage
//! (pause/cancel) them. All operations are scoped to the authenticated
//! user's `user_id` — no cross-user access is possible.

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::subscription_repo::{SubscriptionCycleRow, SubscriptionRow};
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// A subscription with its billing cycles.
#[derive(Debug, serde::Serialize)]
pub struct SubscriptionWithCycles {
    pub subscription: SubscriptionRow,
    pub cycles: Vec<SubscriptionCycleRow>,
}

/// Request body for creating a subscription.
#[derive(Debug, Deserialize)]
pub struct CreateSubscriptionRequest {
    /// Product variant to subscribe to.
    pub variant_id: Uuid,
    /// Quantity per cycle.
    #[serde(default = "default_quantity")]
    pub quantity: i32,
    /// Delivery cadence in days (e.g. 30 for monthly).
    #[serde(default = "default_cadence")]
    pub cadence_days: i32,
}

const fn default_quantity() -> i32 {
    1
}
const fn default_cadence() -> i32 {
    30
}

/// POST /api/v1/subscriptions — create a new subscription for the authenticated user.
///
/// Locks the current variant price. The first billing cycle starts
/// immediately; the subscription worker will create the first order.
pub async fn create_subscription(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<CreateSubscriptionRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;

    if body.quantity < 1 {
        return Err(CoreError::BadRequest("Quantity must be at least 1".into()));
    }

    if body.cadence_days < 7 || body.cadence_days > 365 {
        return Err(CoreError::BadRequest(
            "Cadence must be between 7 and 365 days".into(),
        ));
    }

    // Verify the variant exists and is active
    let repo = state.subscription_repo();
    if !repo.variant_exists_and_active(body.variant_id).await? {
        return Err(CoreError::NotFound(
            "Product variant not found or inactive".into(),
        ));
    }

    // Check user doesn't already have an active subscription for this variant
    if repo
        .has_active_subscription(user_id, body.variant_id)
        .await?
    {
        return Err(CoreError::BadRequest(
            "You already have an active subscription for this product".into(),
        ));
    }

    let sub = repo
        .create(user_id, body.variant_id, body.quantity, body.cadence_days)
        .await?;

    tracing::info!(
        subscription_id = %sub.id,
        user_id = %user_id,
        variant_id = %body.variant_id,
        cadence_days = body.cadence_days,
        "Subscription created"
    );

    Ok(Json(ApiResponse::ok(sub)))
}

/// GET /api/v1/subscriptions — list the authenticated user's subscriptions.
pub async fn list_my_subscriptions(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<SubscriptionRow>>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let (subs, _total) = repo.list_by_user_id(user_id, 1, 100).await?;
    Ok(Json(ApiResponse::ok(subs)))
}

/// GET /api/v1/subscriptions/:id — get a single subscription (must belong to user).
pub async fn get_my_subscription(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<SubscriptionWithCycles>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    // Ownership check: subscription must belong to the authenticated user.
    if sub.user_id != user_id {
        return Err(CoreError::NotFound("Subscription not found".into()));
    }

    let cycles = repo.get_cycles(id).await?;
    Ok(Json(ApiResponse::ok(SubscriptionWithCycles {
        subscription: sub,
        cycles,
    })))
}

/// PATCH /api/v1/subscriptions/:id — update quantity or cadence.
///
/// Customers can change their delivery quantity and cadence at any time.
/// Price is NOT updatable by customers (only admins can override price).
pub async fn update_my_subscription(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateSubscriptionRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    if sub.user_id != user_id {
        return Err(CoreError::NotFound("Subscription not found".into()));
    }

    if sub.status != "active" {
        return Err(CoreError::BadRequest(
            "Only active subscriptions can be updated".into(),
        ));
    }

    let quantity = body.quantity.unwrap_or(sub.quantity);
    let cadence_days = body.cadence_days.unwrap_or(sub.cadence_days);

    if quantity < 1 {
        return Err(CoreError::Validation("Quantity must be at least 1".into()));
    }
    if !(7..=365).contains(&cadence_days) {
        return Err(CoreError::Validation(
            "Cadence must be between 7 and 365 days".into(),
        ));
    }

    // Customers cannot override price — pass current price_locked.
    let updated = repo
        .update_details(id, quantity, cadence_days, sub.price_locked)
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to update subscription: {e}")))?;

    Ok(Json(ApiResponse::ok(updated)))
}

/// Request body for customer subscription updates.
#[derive(Debug, Deserialize)]
pub struct UpdateSubscriptionRequest {
    /// New quantity (1+). If omitted, keeps current.
    pub quantity: Option<i32>,
    /// New cadence in days (7-365). If omitted, keeps current.
    pub cadence_days: Option<i32>,
}

/// Request body for pausing a subscription.
#[derive(Debug, Deserialize)]
pub struct PauseRequest {
    /// How long to pause. Defaults to 30 days from now if omitted.
    pub paused_until: Option<DateTime<Utc>>,
}

/// POST /api/v1/subscriptions/:id/pause — pause the authenticated user's subscription.
pub async fn pause_my_subscription(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<PauseRequest>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    if sub.user_id != user_id {
        return Err(CoreError::NotFound("Subscription not found".into()));
    }

    if sub.status != "active" {
        return Err(CoreError::BadRequest(
            "Only active subscriptions can be paused".into(),
        ));
    }

    let paused_until = body
        .paused_until
        .unwrap_or_else(|| Utc::now() + chrono::Duration::days(30));
    let updated = repo.pause(id, paused_until).await?;

    // Best-effort notification: paused email
    if let (Some(notifications), Some(user), Some((product_name, variant_name))) = (
        state.notifications(),
        state.user_repo().find_by_id(user_id).await.ok().flatten(),
        state
            .subscription_repo()
            .get_subscription_product_info(id)
            .await
            .ok()
            .flatten(),
    ) {
        let resume = updated
            .paused_until
            .map(|d| d.format("%d %b %Y").to_string());
        // Look up the customer's locale from their most recent order so the
        // subscription-paused email is sent in their preferred language.
        // Falls back to "en" for new customers with no prior orders.
        let locale = state
            .order_repo()
            .find_locale_by_email(&user.email)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "en".to_string());
        let _ = notifications
            .send_subscription_paused(
                &user.email,
                &user.first_name,
                &product_name,
                &variant_name,
                sub.quantity,
                &format!("£{:.2}", sub.price_locked),
                resume.as_deref(),
                &locale,
            )
            .await;
    }

    Ok(Json(ApiResponse::ok(updated)))
}

/// POST /api/v1/subscriptions/:id/cancel — cancel the authenticated user's subscription.
pub async fn cancel_my_subscription(
    auth: AuthUser,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<SubscriptionRow>>, CoreError> {
    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    if sub.user_id != user_id {
        return Err(CoreError::NotFound("Subscription not found".into()));
    }

    if sub.status == "cancelled" || sub.status == "expired" {
        return Err(CoreError::BadRequest(
            "Subscription is already cancelled or expired".into(),
        ));
    }

    let updated = repo.cancel(id).await?;

    // Best-effort notification: cancelled email
    if let (Some(notifications), Some(user), Some((product_name, variant_name))) = (
        state.notifications(),
        state.user_repo().find_by_id(user_id).await.ok().flatten(),
        state
            .subscription_repo()
            .get_subscription_product_info(id)
            .await
            .ok()
            .flatten(),
    ) {
        // Look up the customer's locale from their most recent order so
        // the cancellation email is sent in their preferred language.
        // Falls back to "en" for new customers with no prior orders.
        let locale = state
            .order_repo()
            .find_locale_by_email(&user.email)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "en".to_string());
        let _ = notifications
            .send_subscription_cancelled(
                &user.email,
                &user.first_name,
                &product_name,
                &variant_name,
                sub.quantity,
                &format!("£{:.2}", sub.price_locked),
                &locale,
            )
            .await;
    }

    Ok(Json(ApiResponse::ok(updated)))
}

/// Response for mandate setup — contains the `GoCardless` redirect URL.
#[derive(Debug, serde::Serialize)]
pub struct MandateSetupResponse {
    /// `GoCardless` redirect URL for the customer to authorise the Direct Debit.
    pub redirect_url: String,
}

/// POST /api/v1/subscriptions/:id/setup-mandate — create a `GoCardless` redirect
/// flow to set up a Direct Debit mandate for recurring billing.
///
/// The customer is redirected to `GoCardless` to authorise the DD. On return,
/// the `complete` handler at `/api/v1/gocardless/complete` stores the mandate
/// on the subscription (identified by the `subscription_id` query param).
pub async fn setup_mandate(
    auth: AuthUser,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<MandateSetupResponse>>, CoreError> {
    let config = state.config();
    if config.gocardless_access_token.is_empty() {
        return Err(CoreError::BadRequest(
            "Direct Debit is not configured".into(),
        ));
    }

    let user_id = auth
        .user_id
        .parse::<Uuid>()
        .map_err(|_| CoreError::BadRequest("Invalid user ID".into()))?;
    let repo = state.subscription_repo();
    let sub = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Subscription not found".into()))?;

    if sub.user_id != user_id {
        return Err(CoreError::NotFound("Subscription not found".into()));
    }

    if sub.status != "active" && sub.status != "past_due" {
        return Err(CoreError::BadRequest(
            "Only active subscriptions can set up Direct Debit".into(),
        ));
    }

    // Build the success redirect URL. The base URL is derived from the
    // incoming request's Host header (supports multi-domain deployments).
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(axum::http::HeaderName::from_static("host")))
        .and_then(|v: &axum::http::HeaderValue| v.to_str().ok())
        .unwrap_or("kingstonpeptides.com");
    let scheme = if host.starts_with("localhost") {
        "http"
    } else {
        "https"
    };
    let base = format!("{scheme}://{host}");

    let api_base = if config.gocardless_environment == "sandbox" {
        "https://api-sandbox.gocardless.com"
    } else {
        "https://api.gocardless.com"
    };

    let success_url =
        format!("{base}/payment/gocardless/complete?flow_id={{FLOW_ID}}&subscription_id={id}");

    let client = crate::http_client::build_http_client();
    let resp = client
        .post(format!("{api_base}/redirect_flows"))
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", "2015-07-06")
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "redirect_flows": {
                "description": "Kingston Peptides Subscription",
                "session_token": format!("sub-mandate-{id}"),
                "success_redirect_url": success_url,
                "links": {
                    "creditor": config.gocardless_creditor_id
                }
            }
        }))
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("GoCardless API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(CoreError::Internal(anyhow::anyhow!(
            "GoCardless API returned {status}: {body}"
        )));
    }

    let gc_resp: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse GC response: {e}")))?;

    let redirect_url = gc_resp["redirect_flows"]["redirect_url"]
        .as_str()
        .ok_or_else(|| {
            CoreError::Internal(anyhow::anyhow!(
                "Missing redirect_url in GoCardless response"
            ))
        })?;

    Ok(Json(ApiResponse::ok(MandateSetupResponse {
        redirect_url: redirect_url.to_string(),
    })))
}
