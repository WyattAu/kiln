//! GoCardless Direct Debit payment endpoints.
//!
//! Flow: redirect flow (mandate setup) then create payment then webhook confirmation.
//! Mirrors the `fena.rs` pattern but with a two-step mandate+payment flow.

#![allow(clippy::too_many_lines, clippy::doc_markdown)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::subscription_repo::GoCardlessPaymentStatus;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

// ── GoCardless API types ───────────────────────────────────────────

/// Extract the base URL from the incoming request's Host header.
/// Supports multi-domain deployments (.com, .co.uk, www variants).
#[allow(dead_code)]
fn request_base_url(headers: &HeaderMap, fallback: &str) -> String {
    // Check X-Forwarded-Host first (Render proxy), then Host
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(HeaderName::from_static("host")))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if host.is_empty() {
        return fallback.to_string();
    }
    // Determine scheme: assume HTTPS for production domains
    let scheme = if host.starts_with("localhost") {
        "http"
    } else {
        "https"
    };
    format!("{scheme}://{host}")
}

/// GoCardless API base URL (sandbox or live).
#[allow(clippy::missing_const_for_fn)]
fn gc_api_base(env: &str) -> &str {
    if env == "sandbox" {
        "https://api-sandbox.gocardless.com"
    } else {
        "https://api.gocardless.com"
    }
}

/// GoCardless API version header.
const GC_VERSION: &str = "2015-07-06";

// ── Request / Response structs ─────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateRedirectFlowRequest {
    pub order_id: Uuid,
}

#[derive(Debug, Deserialize)]
#[allow(clippy::struct_field_names)]
pub struct CompleteRedirectFlowQuery {
    pub flow_id: String,
    pub order_id: Option<Uuid>,
    /// Present when completing a subscription mandate setup (no order).
    pub subscription_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct RedirectFlowResponse {
    pub redirect_url: String,
    pub flow_id: String,
}

// ── GoCardless API response types ──────────────────────────────────

#[derive(Debug, Deserialize)]
struct GcRedirectFlowResponse {
    redirect_flows: GcRedirectFlow,
}

#[derive(Debug, Deserialize)]
struct GcRedirectFlow {
    id: String,
    redirect_url: String,
    links: GcRedirectFlowLinks,
}

#[derive(Debug, Deserialize)]
struct GcRedirectFlowLinks {
    #[serde(default)]
    mandate: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GcPaymentResponse {
    payments: GcPayment,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct GcPayment {
    id: String,
    status: String,
    charge_date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct GcWebhookPayload {
    events: Vec<GcEvent>,
}

#[derive(Debug, Deserialize)]
struct GcEvent {
    #[serde(rename = "type")]
    event_type: String,
    action: String,
    links: GcEventLinks,
}

#[derive(Debug, Deserialize)]
struct GcEventLinks {
    payment: Option<String>,
    mandate: Option<String>,
}

// ── Endpoints ──────────────────────────────────────────────────────

/// POST /api/v1/gocardless/create
///
/// Creates a GoCardless Redirect Flow for mandate setup.
/// The customer is redirected to a GoCardless-hosted page to enter
/// GET /api/v1/gocardless/diagnostic -- test GoCardless API connectivity from Render
pub async fn diagnostic(
    State(state): State<AppState>,
    _headers: HeaderMap,
) -> Result<Json<serde_json::Value>, CoreError> {
    let config = state.config();
    let client = crate::http_client::build_http_client();
    let api_url = format!(
        "{}/redirect_flows",
        gc_api_base(&config.gocardless_environment)
    );

    let frontend_url = &config.public_base_url;

    let mut result = serde_json::json!({
        "environment": config.gocardless_environment,
        "token_set": !config.gocardless_access_token.is_empty(),
        "token_prefix": config.gocardless_access_token.get(..8).unwrap_or(""),
        "api_url": api_url,
        "base_url": frontend_url,
    });

    match client
        .post(&api_url)
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "redirect_flows": {
                "description": "KP diagnostic test",
                "session_token": "diag-test",
                "success_redirect_url": format!("{frontend_url}/payment/gocardless/complete?flow_id={{FLOW_ID}}"),
            }
        }))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            result["gc_status"] = serde_json::json!(status);
            result["gc_body"] = serde_json::json!(body);
            result["ok"] = serde_json::json!((200..400).contains(&status));
        }
        Err(e) => {
            result["gc_error"] = serde_json::json!(e.to_string());
            result["ok"] = serde_json::json!(false);
        }
    }

    Ok(Json(result))
}

pub async fn create_redirect_flow(
    State(state): State<AppState>,
    _headers: HeaderMap,
    Json(body): Json<CreateRedirectFlowRequest>,
) -> Result<Json<ApiResponse<RedirectFlowResponse>>, CoreError> {
    // Feature-flag guard — 404 if GoCardless DD is disabled
    crate::payment_guard::require_provider(&state, "gocardless")?;

    let config = state.config();

    if config.gocardless_access_token.is_empty() {
        return Err(CoreError::BadRequest("GoCardless is not configured".into()));
    }

    // Look up order
    let order = state
        .subscription_repo()
        .find_pending_payment_order(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (order_id, order_number, _total) = (order.id, order.order_number, order.total);

    // Call GoCardless API to create a redirect flow
    let client = crate::http_client::build_http_client();
    let api_url = format!(
        "{}/redirect_flows",
        gc_api_base(&config.gocardless_environment)
    );

    // Redirect URLs must point to the FRONTEND (the storefront domain),
    // not the API. The frontend pages call the API to complete the flow.
    let frontend_url = &config.public_base_url;

    let mut request_body = serde_json::json!({
        "redirect_flows": {
            "description": format!("Order {order_number}"),
            "session_token": order_id.to_string(),
            "success_redirect_url": format!("{frontend_url}/payment/gocardless/complete?flow_id={{FLOW_ID}}&order_id={order_id}"),
            "prefilled_customer": {},
        }
    });

    if !config.gocardless_creditor_id.is_empty() {
        request_body["redirect_flows"]["links"] =
            serde_json::json!({"creditor": config.gocardless_creditor_id});
    }

    let resp = client
        .post(&api_url)
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&request_body)
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("GoCardless API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body, "GoCardless redirect flow creation failed");
        return Err(CoreError::BadRequest(format!(
            "GoCardless API error ({status}): {body}"
        )));
    }

    let gc_resp: GcRedirectFlowResponse = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse GoCardless response: {e}"))
    })?;

    tracing::info!(
        flow_id = %gc_resp.redirect_flows.id,
        order_id = %order_id,
        "GoCardless redirect flow created"
    );

    Ok(Json(ApiResponse::ok(RedirectFlowResponse {
        redirect_url: gc_resp.redirect_flows.redirect_url,
        flow_id: gc_resp.redirect_flows.id,
    })))
}

/// Complete a GoCardless redirect flow and extract the mandate ID.
///
/// Shared by both the order-based and subscription-mandate paths.
async fn complete_gc_flow_get_mandate(
    access_token: &str,
    environment: &str,
    flow_id: &str,
) -> Result<String, CoreError> {
    let client = crate::http_client::build_http_client();
    let api_url = format!(
        "{}/redirect_flows/{}/actions/complete",
        gc_api_base(environment),
        flow_id
    );

    let resp = client
        .post(&api_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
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

    let gc_resp: GcRedirectFlowResponse = resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse GC response: {e}")))?;

    let mandate_id = gc_resp.redirect_flows.links.mandate.unwrap_or_default();

    if mandate_id.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "GoCardless returned no mandate ID after redirect flow completion"
        )));
    }

    Ok(mandate_id)
}

/// GET /api/v1/gocardless/complete?flow_id=...&order_id=... (or ?subscription_id=...)
///
/// Called after the customer completes the GoCardless mandate setup.
/// When `order_id` is provided: completes the flow, creates a payment against
/// the mandate, and stores the payment record.
/// When `subscription_id` is provided: completes the flow and stores the
/// mandate on the subscription for recurring billing (no immediate payment).
pub async fn complete_redirect_flow(
    State(state): State<AppState>,
    Query(query): Query<CompleteRedirectFlowQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let config = state.config();
    let repo = state.subscription_repo();

    // ── Branch 1: Subscription mandate setup (no order/payment) ────
    if let Some(sub_id) = query.subscription_id {
        return complete_subscription_mandate(
            repo,
            &config.gocardless_access_token,
            &config.gocardless_environment,
            sub_id,
            &query.flow_id,
        )
        .await;
    }

    // ── Branch 2: Order-based flow ────────────────────────────────
    let order_id_param = query
        .order_id
        .context("order_id or subscription_id is required")?;

    // Look up order
    let order = repo
        .find_pending_payment_order(order_id_param)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (order_id, order_number, total) = (order.id, order.order_number, order.total);

    // Complete the redirect flow with GoCardless
    let mandate_id = gc_complete_flow(
        &config.gocardless_access_token,
        &config.gocardless_environment,
        &query.flow_id,
    )
    .await?;

    // Create payment against the mandate
    let charge_date = chrono::Utc::now().date_naive() + chrono::Duration::days(5);
    let (gc_payment_id, gc_status) = gc_create_payment(
        &config.gocardless_access_token,
        &config.gocardless_environment,
        &mandate_id,
        &order_number,
        total,
        charge_date,
    )
    .await?;

    // Store the payment record
    let _id: Uuid = repo
        .insert_gocardless_payment(
            order_id,
            &gc_payment_id,
            &mandate_id,
            &query.flow_id,
            total,
            &gc_status,
            charge_date,
        )
        .await?;

    tracing::info!(
        gc_payment_id = %gc_payment_id,
        mandate_id = %mandate_id,
        order_id = %order_id,
        status = %gc_status,
        "GoCardless payment created"
    );

    // Link subscription if this order belongs to one
    link_subscription_mandate_if_applicable(repo, order_id, &mandate_id).await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "gc_payment_id": gc_payment_id,
        "mandate_id": mandate_id,
        "status": gc_status,
        "charge_date": charge_date,
    }))))
}

/// Complete a subscription mandate-only flow (no payment).
async fn complete_subscription_mandate(
    repo: &std::sync::Arc<dyn crate::ports::SubscriptionPort>,
    access_token: &str,
    environment: &str,
    sub_id: Uuid,
    flow_id: &str,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let mandate_id = complete_gc_flow_get_mandate(access_token, environment, flow_id).await?;

    if let Err(e) = repo.set_mandate_id(sub_id, mandate_id.clone()).await {
        tracing::warn!(subscription_id = %sub_id, error = %e, "Failed to store mandate on subscription");
    } else {
        tracing::info!(subscription_id = %sub_id, mandate_id = %mandate_id, "Stored GoCardless mandate on subscription");
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "mandate_id": mandate_id,
        "subscription_id": sub_id,
        "status": "mandate_established",
    }))))
}

/// Complete a GoCardless redirect flow and return the mandate ID.
async fn gc_complete_flow(
    access_token: &str,
    environment: &str,
    flow_id: &str,
) -> Result<String, CoreError> {
    let client = crate::http_client::build_http_client();
    let api_url = format!(
        "{}/redirect_flows/{}/actions/complete",
        gc_api_base(environment),
        flow_id
    );

    let resp = client
        .post(&api_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&serde_json::json!({"data": {}}))
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("GoCardless API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body, "GoCardless redirect flow completion failed");
        return Err(CoreError::Internal(anyhow::anyhow!(
            "GoCardless complete returned {status}"
        )));
    }

    let gc_resp: GcRedirectFlowResponse = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse GoCardless response: {e}"))
    })?;

    let mandate_id = gc_resp.redirect_flows.links.mandate.unwrap_or_default();
    if mandate_id.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "GoCardless returned no mandate ID after redirect flow completion"
        )));
    }

    tracing::info!(flow_id = %flow_id, mandate_id = %mandate_id, "GoCardless mandate established");
    Ok(mandate_id)
}

/// Create a GoCardless payment against a mandate.
/// Returns `(payment_id, status)`.
async fn gc_create_payment(
    access_token: &str,
    environment: &str,
    mandate_id: &str,
    order_number: &str,
    total: Decimal,
    charge_date: chrono::NaiveDate,
) -> Result<(String, String), CoreError> {
    let pence: i64 = (total * Decimal::from(100)).try_into().map_err(|e| {
        tracing::error!(error = ?e, "GoCardless pence conversion overflow");
        CoreError::Internal(anyhow::anyhow!("Amount too large for payment processing"))
    })?;
    let client = crate::http_client::build_http_client();
    let payment_api_url = format!("{}/payments", gc_api_base(environment));

    let payment_body = serde_json::json!({
        "payments": {
            "amount": pence,
            "currency": "GBP",
            "charge_date": charge_date.format("%Y-%m-%d").to_string(),
            "reference": order_number,
            "links": { "mandate": mandate_id }
        }
    });

    let pay_resp = client
        .post(&payment_api_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&payment_body)
        .send()
        .await
        .map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("GoCardless payment creation error: {e}"))
        })?;

    if !pay_resp.status().is_success() {
        let status = pay_resp.status();
        let body = pay_resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body, "GoCardless payment creation failed");
        return Err(CoreError::Internal(anyhow::anyhow!(
            "GoCardless payment API returned {status}"
        )));
    }

    let gc_payment: GcPaymentResponse = pay_resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!(
            "Failed to parse GoCardless payment response: {e}"
        ))
    })?;

    Ok((gc_payment.payments.id, gc_payment.payments.status))
}

/// If the order belongs to a subscription, store the mandate for recurring billing.
async fn link_subscription_mandate_if_applicable(
    repo: &std::sync::Arc<dyn crate::ports::SubscriptionPort>,
    order_id: Uuid,
    mandate_id: &str,
) {
    if let Ok(Some(sub_id)) = repo.find_subscription_id_by_order(order_id).await {
        if let Err(e) = repo.set_mandate_id(sub_id, mandate_id.to_string()).await {
            tracing::warn!(subscription_id = %sub_id, error = %e, "Failed to store mandate on subscription");
        } else {
            tracing::info!(subscription_id = %sub_id, mandate_id = %mandate_id, "Stored GoCardless mandate on subscription for recurring billing");
        }
    }
}

// ── Instant Bank Pay (Open Banking) ────────────────────────────────
// DISABLED: Replaced by FENA. Code preserved for re-enablement.
// To re-enable, uncomment the routes in routes/mod.rs.

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub struct CreateIbpRequest {
    pub order_id: Uuid,
}

#[allow(dead_code)]
#[derive(Debug, Serialize)]
pub struct IbpResponse {
    pub authorisation_url: String,
    pub billing_request_id: String,
    pub mandate_id: Option<String>,
}

/// POST /api/v1/gocardless/ibp/create
///
/// Creates a GoCardless Instant Bank Pay billing request for instant
/// bank transfer via Open Banking. Customer is redirected to their
/// banking app to approve the payment.
#[allow(dead_code)]
pub async fn create_ibp(
    State(state): State<AppState>,
    _headers: HeaderMap,
    Json(body): Json<CreateIbpRequest>,
) -> Result<Json<ApiResponse<IbpResponse>>, CoreError> {
    let config = state.config();

    if config.gocardless_access_token.is_empty() {
        return Err(CoreError::BadRequest("GoCardless is not configured".into()));
    }

    // Look up order
    let order = state
        .subscription_repo()
        .find_pending_payment_order(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (order_id, order_number, total) = (order.id, order.order_number, order.total);
    let frontend_url = &config.public_base_url;
    let pence: i64 = (total * Decimal::from(100)).try_into().map_err(|e| {
        tracing::error!(error = ?e, "GoCardless pence conversion overflow");
        CoreError::Internal(anyhow::anyhow!("Amount too large for payment processing"))
    })?;
    let client = crate::http_client::build_http_client();
    let api_base = gc_api_base(&config.gocardless_environment);

    // Step 1: Create a billing request with payment request
    let br_resp = client
        .post(format!("{api_base}/billing_requests"))
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "billing_requests": {
                "mandate_request": {
                    "scheme": "bacs"
                },
                "payment_request": {
                    "description": format!("Order {order_number}"),
                    "amount": pence,
                    "currency": "GBP",
                    "scheme": "faster_payments"
                }
            }
        }))
        .send()
        .await
        .map_err(|e| {
            CoreError::Internal(anyhow::anyhow!("GoCardless billing request error: {e}"))
        })?;

    if !br_resp.status().is_success() {
        let status = br_resp.status();
        let body = br_resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body, "GoCardless billing request failed");
        return Err(CoreError::BadRequest(format!(
            "GoCardless billing request error ({status}): {body}"
        )));
    }

    let br_json: serde_json::Value = br_resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!(
            "Failed to parse billing request response: {e}"
        ))
    })?;
    let billing_request_id = br_json["billing_requests"]["id"]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing billing request ID")))?
        .to_string();

    // Step 2: Create an Instant Bank Pay link
    let ibp_resp = client
        .post(format!("{api_base}/billing_request_flows"))
        .header("Authorization", format!("Bearer {}", config.gocardless_access_token))
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "billing_request_flows": {
                "redirect_uri": format!("{frontend_url}/payment/gocardless/ibp-complete?billing_request_id={billing_request_id}&order_id={order_id}"),
                "exit_uri": format!("{frontend_url}/payment/gocardless/ibp-complete?order_id={order_id}"),
                "links": {
                    "billing_request": billing_request_id
                }
            }
        }))
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("GoCardless IBP flow error: {e}")))?;

    if !ibp_resp.status().is_success() {
        let status = ibp_resp.status();
        let body = ibp_resp.text().await.unwrap_or_default();
        tracing::error!(status = %status, body = %body, "GoCardless IBP flow creation failed");
        return Err(CoreError::BadRequest(format!(
            "GoCardless IBP error ({status}): {body}"
        )));
    }

    let ibp_json: serde_json::Value = ibp_resp
        .json()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("Failed to parse IBP response: {e}")))?;
    let authorisation_url = ibp_json["billing_request_flows"]["authorisation_url"]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Missing authorisation URL")))?
        .to_string();

    // Step 3: Create an Instant Bank Pay installer (enables IBP on the flow)
    let _ = client
        .post(format!(
            "{api_base}/billing_requests/{billing_request_id}/actions/instant_bank_pay"
        ))
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "data": {
                "bank": {}
            }
        }))
        .send()
        .await;

    tracing::info!(
        billing_request_id = %billing_request_id,
        order_id = %order_id,
        "GoCardless Instant Bank Pay flow created"
    );

    Ok(Json(ApiResponse::ok(IbpResponse {
        authorisation_url,
        billing_request_id,
        mandate_id: None,
    })))
}

/// GET /api/v1/gocardless/ibp-complete?billing_request_id=...&order_id=...
///
/// Called after the customer completes Instant Bank Pay.
/// Checks the billing request status and creates a payment if confirmed.
#[allow(dead_code)]
pub async fn complete_ibp(
    State(state): State<AppState>,
    Query(query): Query<CompleteRedirectFlowQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let config = state.config();
    let repo = state.subscription_repo();

    // Look up order
    let order_id_param = query
        .order_id
        .context("order_id is required for IBP completion")?;
    let order = repo
        .find_pending_payment_order(order_id_param)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (order_id, order_number, total) = (order.id, order.order_number, order.total);

    // Fetch billing request status from GoCardless
    let client = crate::http_client::build_http_client();
    let api_base = gc_api_base(&config.gocardless_environment);

    let resp = client
        .get(format!("{api_base}/billing_requests/{}", query.flow_id))
        .header(
            "Authorization",
            format!("Bearer {}", config.gocardless_access_token),
        )
        .header("GoCardless-Version", GC_VERSION)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("GoCardless API error: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(CoreError::BadRequest(format!(
            "GoCardless billing request fetch error ({status}): {body}"
        )));
    }

    let br_json: serde_json::Value = resp.json().await.map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to parse billing request: {e}"))
    })?;

    let br_status = br_json["billing_requests"]["status"]
        .as_str()
        .unwrap_or("unknown");
    let mandate_id = br_json["billing_requests"]["mandate_request_links"]
        .get("mandate")
        .and_then(|m| m.as_str())
        .unwrap_or("");

    tracing::info!(
        billing_request_id = %query.flow_id,
        status = br_status,
        mandate_id = mandate_id,
        order_id = %order_id,
        "GoCardless IBP completion checked"
    );

    // Store the payment record
    let gc_payment_id = query.flow_id.clone();
    let _id: Uuid = repo
        .insert_gocardless_payment_ibp(order_id, &gc_payment_id, mandate_id, total, br_status)
        .await?;

    // If IBP includes a mandate, store it on the subscription
    if !mandate_id.is_empty() {
        let sub_id: Option<Uuid> = repo
            .find_subscription_id_by_order(order_id)
            .await
            .ok()
            .flatten();

        if let Some(sid) = sub_id {
            let _ = repo.set_mandate_id(sid, mandate_id.to_string()).await;
            tracing::info!(subscription_id = %sid, mandate_id, "Stored IBP mandate on subscription");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "billing_request_id": gc_payment_id,
        "mandate_id": mandate_id,
        "status": br_status,
        "order_number": order_number,
    }))))
}

/// GET /api/v1/gocardless/status/{order_id}
///
/// Returns the latest GoCardless payment status for an order.
pub async fn get_status(
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<GoCardlessPaymentStatus>>, CoreError> {
    let row = state
        .subscription_repo()
        .get_payment_status(order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("No GoCardless payment found for this order".into()))?;

    Ok(Json(ApiResponse::ok(row)))
}

/// POST /api/v1/gocardless/webhook
///
/// GoCardless webhook endpoint. Verifies HMAC-SHA256 signature over raw body,
/// then processes events.
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let webhook_secret = &state.config().gocardless_webhook_secret;
    if webhook_secret.is_empty() {
        return Err(CoreError::BadRequest(
            "GoCardless webhook secret not configured".into(),
        ));
    }

    // GoCardless sends signature in "Webhook-Signature" header
    let signature_header = headers
        .get("Webhook-Signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let payload_str = std::str::from_utf8(&body_bytes)
        .map_err(|_| CoreError::BadRequest("Invalid UTF-8 in webhook body".into()))?;

    // Verify signature using webhookkit
    let gc_event =
        webhookkit::verify_gocardless_webhook(payload_str, signature_header, webhook_secret)
            .map_err(|e| match e {
                webhookkit::WebhookError::InvalidSignature => CoreError::Unauthorized,
                _ => CoreError::BadRequest(format!("GoCardless webhook verification failed: {e}")),
            })?;

    // GoCardless events are in the "events" array — extract first event
    let first_event = gc_event
        .payload
        .get("events")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let event_type = first_event
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let action = first_event
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let links_value = first_event
        .get("links")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    // Convert to the local GcEvent format for process_event
    let event = GcEvent {
        event_type,
        action,
        links: serde_json::from_value(links_value).unwrap_or(GcEventLinks {
            payment: None,
            mandate: None,
        }),
    };

    // ── Event ledger (RESEARCH_LOOP cycle 2 iter 3; claim/release
    //    protocol from cycle 3 iter 1) ──────────────────────────────────
    // Providers redeliver until acknowledged. The receipt ledger makes
    // replays safe no-ops; claiming the receipt BEFORE processing and
    // RELEASING it on failure is what makes redelivery actually work —
    // a receipt left behind by a failed attempt would suppress the very
    // retry that recovers the event (Omni.Webhook).
    let event_id = first_event
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let claimed = !event_id.is_empty();
    if claimed
        && matches!(
            crate::routes::webhook_ledger::claim(
                state.pool(),
                "gocardless",
                &event_id,
                payload_str,
            )
            .await
            .map_err(|e| {
                // Ledger unavailable: fail the delivery so the provider
                // retries — never process without a receipt.
                tracing::warn!(error = %e, "webhook ledger unavailable");
                CoreError::Internal(anyhow::anyhow!("webhook ledger unavailable"))
            })?,
            crate::routes::webhook_ledger::Claim::AlreadyClaimed
        )
    {
        tracing::debug!(event_id = %event_id, "GoCardless webhook replay — ledger ack, skipping");
        return Ok(Json(ApiResponse::ok(
            serde_json::json!({"ok": true, "replay": true}),
        )));
    }

    if let Err(e) = Box::pin(process_event(state.clone(), &event)).await {
        // Transient failures must return 5xx so the provider redelivers —
        // the previous swallow-and-ack lost events forever (at-most-once).
        tracing::warn!(
            event_type = %event.event_type,
            action = %event.action,
            error = %e,
            "Failed to process GoCardless webhook event — returning 502 for redelivery"
        );
        if claimed {
            // Release the claim so the retry re-processes instead of
            // colliding with its own stale receipt.
            if let Err(release_err) =
                crate::routes::webhook_ledger::release(state.pool(), "gocardless", &event_id).await
            {
                tracing::error!(error = %release_err, "failed to release webhook claim");
            }
        }
        return Err(CoreError::Internal(anyhow::anyhow!(
            "webhook processing failed: {e}"
        )));
    }
    if claimed
        && let Err(e) =
            crate::routes::webhook_ledger::mark_processed(state.pool(), "gocardless", &event_id)
                .await
    {
        // The event WAS processed; failing the response would replay it,
        // and replay is a ledger no-op — so log rather than 5xx.
        tracing::warn!(error = %e, "webhook processed but mark_processed failed");
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({"ok": true}))))
}

/// Process a single GoCardless webhook event.
async fn process_event(state: AppState, event: &GcEvent) -> Result<(), anyhow::Error> {
    let repo = state.subscription_repo();
    let event_key = format!("{}.{}", event.event_type, event.action);
    tracing::info!(event = %event_key, "GoCardless webhook event received");

    match (event.event_type.as_str(), event.action.as_str()) {
        ("payments", "confirmed") => {
            let gc_payment_id = event.links.payment.as_deref().context("No payment link")?;

            // Update payment status
            repo.mark_payment_confirmed(gc_payment_id).await?;

            // Mark order as paid
            // Idempotent: mark_order_paid_by_payment only updates pending_payment orders.
            // Returns None if already paid (webhook replay).
            match repo.mark_order_paid_by_payment(gc_payment_id).await? {
                Some(order_id) => {
                    // Use unified pipeline for confirmation emails + invoice.
                    let _ = crate::services::payment_pipeline::confirm_payment(
                        &state,
                        order_id,
                        "GoCardless",
                    )
                    .await;
                }
                None => {
                    tracing::debug!(gc_payment_id = %gc_payment_id, "GoCardless webhook replay — order already paid");
                }
            }
        }
        ("payments", "failed") => {
            let gc_payment_id = event.links.payment.as_deref().context("No payment link")?;

            repo.mark_payment_failed(gc_payment_id).await?;

            // Look up order for email notification + subscription linkage
            let order_id: Option<Uuid> = repo.get_order_id_by_payment(gc_payment_id).await?;

            tracing::warn!(gc_payment_id = %gc_payment_id, "GoCardless payment failed");

            if let Some(oid) = order_id {
                send_payment_email(&state, oid, "failed").await;

                // Release stock reservation on GoCardless payment failure.
                if let Err(e) = state.stock_service().release_reservation(oid).await {
                    tracing::warn!(error = %e, order_id = %oid, "Failed to release stock on GoCardless payment failure");
                }

                // Wire failure to subscription dunning: find the subscription
                // associated with this cycle's order and mark it past_due.
                let sub_id: Option<Uuid> =
                    repo.find_subscription_id_by_order(oid).await.ok().flatten();

                if let Some(sid) = sub_id {
                    if let Err(e) = repo.mark_past_due(sid).await {
                        tracing::warn!(
                            subscription_id = %sid,
                            error = %e,
                            "Failed to mark subscription past_due after GC payment failure"
                        );
                    } else {
                        tracing::info!(
                            subscription_id = %sid,
                            "Marked subscription past_due due to GC payment failure"
                        );
                    }
                }
            }
        }
        ("payments", "submitted") => {
            if let Some(gc_payment_id) = &event.links.payment {
                repo.mark_payment_submitted(gc_payment_id).await?;
            }
        }
        ("mandates", "cancelled") => {
            if let Some(mandate_id) = &event.links.mandate {
                tracing::info!(mandate_id = %mandate_id, "GoCardless mandate cancelled");

                // Clear the mandate from all subscriptions using it and mark
                // them past_due so the dunning cycle can notify the customer.
                match repo.clear_mandate_id(mandate_id).await {
                    Ok(count) if count > 0 => {
                        tracing::info!(
                            mandate_id = %mandate_id,
                            affected = count,
                            "Cleared mandate and marked subscriptions past_due"
                        );
                    }
                    Ok(_) => {
                        tracing::debug!(mandate_id = %mandate_id, "No subscriptions using this mandate");
                    }
                    Err(e) => {
                        tracing::warn!(mandate_id = %mandate_id, error = %e, "Failed to clear mandate from subscriptions");
                    }
                }
            }
        }
        _ => {
            tracing::debug!(event = %event_key, "Unhandled GoCardless event (ignored)");
        }
    }

    Ok(())
}

/// Send payment notification email (best-effort).
/// Follows the same pattern as fena.rs webhook handler.
async fn send_payment_email(state: &AppState, order_id: Uuid, result: &str) {
    if order_id == Uuid::nil() {
        return;
    }
    let Some(sender) = state.email_sender() else {
        return;
    };

    let order_details = state
        .subscription_repo()
        .get_order_email_info(order_id)
        .await;

    let Ok(Some(info)) = order_details else {
        return;
    };

    let order_date_display = info.created_at.format("%d %b %Y").to_string();
    let shipping_address_display =
        ecom_email::templates::format_shipping_address(info.shipping_address.as_ref());
    let payment_method_key = ecom_email::templates::payment_method_key(&info.payment_method);

    let html = if result == "failed" {
        // Failed payment → dedicated template with a retry CTA.
        let data = ecom_email::templates::PaymentFailedData {
            first_name: info.first_name.clone(),
            order_number: info.order_number.clone(),
            amount: format!("{}", info.total),
            order_token: info.secure_token.clone(),
        };
        state.render_email(ecom_email::templates::template_names::PAYMENT_FAILED, &data)
    } else {
        // Direct-debit orders have no line items snapshot here; the total
        // breakdown is reconstructed from the order row so it adds up when
        // a promo discount was applied.
        let subtotal = info.total + info.discount_amount;
        let data = ecom_email::templates::PaymentReceivedData {
            first_name: info.first_name.clone(),
            order_number: info.order_number.clone(),
            order_date: order_date_display,
            order_token: info.secure_token.clone(),
            coin: "Direct Debit".to_string(),
            amount: format!("{}", info.total),
            subtotal: format!("{subtotal}"),
            promo_code: info.promo_code.clone().unwrap_or_default(),
            promo_discount: format!("{}", info.discount_amount),
            subtotal_after_promo: format!("{}", info.total),
            gbp_total: format!("{}", info.total),
            shipping: format!("{}", info.shipping_cost),
            currency: "GBP".to_string(),
            confirmations: 1,
            items: vec![],
            shipping_address: shipping_address_display,
            payment_method_key,
        };
        state.render_email(
            ecom_email::templates::template_names::PAYMENT_RECEIVED,
            &data,
        )
    };

    match html {
        Some(Ok(html)) => {
            let subject = if result == "failed" {
                format!("Payment Issue - {}", info.order_number)
            } else {
                format!("Payment Received - {}", info.order_number)
            };
            if let Err(e) = sender.send(&info.email, &subject, &html).await {
                tracing::warn!(error = %e, "Failed to enqueue GoCardless payment email");
            }
        }
        Some(Err(e)) => {
            tracing::warn!(error = %e, "Failed to render GoCardless payment email");
        }
        None => {
            tracing::warn!("Email globals not configured — skipping GoCardless payment email");
        }
    }
}

use anyhow::Context as _;
