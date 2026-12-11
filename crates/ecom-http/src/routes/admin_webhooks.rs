//! Admin: outbound merchant webhook endpoints (G-PLATFORM-01).

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::merchant_webhook_repo::{
    MerchantWebhookRepo, WebhookDeliveryRow, WebhookEndpointRow,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::middleware::auth::RequireAdmin;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateEndpointRequest {
    /// HTTPS endpoint receiving signed POSTs.
    pub url: String,
    /// Event types (`order.paid`, `order.refunded`, or `*`).
    #[serde(default = "default_events")]
    pub events: Vec<String>,
}

fn default_events() -> Vec<String> {
    vec!["order.paid".to_string(), "order.refunded".to_string()]
}

fn generate_secret() -> String {
    // 64 hex chars from two UUIDv4s (uuid is already a kernel dep).
    format!(
        "whsec_{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn valid_url(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://localhost")
        || url.starts_with("http://127.0.0.1")
}

const KNOWN_EVENTS: [&str; 3] = ["order.paid", "order.refunded", "*"];

fn validate_events(events: &[String]) -> Result<(), CoreError> {
    if events.is_empty() {
        return Err(CoreError::BadRequest("events must not be empty".into()));
    }
    for e in events {
        if !KNOWN_EVENTS.contains(&e.as_str()) {
            return Err(CoreError::BadRequest(format!(
                "unknown event '{e}' (allowed: order.paid, order.refunded, *)"
            )));
        }
    }
    Ok(())
}

/// GET /api/v1/admin/webhooks — endpoints with recent deliveries.
pub async fn list_endpoints(
    _auth: RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, CoreError> {
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let endpoints = repo
        .list_endpoints()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let mut out = Vec::new();
    for e in endpoints {
        let deliveries = repo
            .recent_deliveries(e.id, 5)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        out.push(
            serde_json::to_value(WebhookEndpointOut {
                endpoint: e,
                recent_deliveries: deliveries,
            })
            .map_err(|e| CoreError::Internal(e.into()))?,
        );
    }
    Ok(Json(ApiResponse::ok(out)))
}

#[derive(serde::Serialize)]
struct WebhookEndpointOut {
    endpoint: WebhookEndpointRow,
    recent_deliveries: Vec<WebhookDeliveryRow>,
}

/// POST /api/v1/admin/webhooks — register an endpoint (secret generated,
/// returned once for merchant storage).
pub async fn create_endpoint(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<CreateEndpointRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if !valid_url(&body.url) {
        return Err(CoreError::BadRequest(
            "url must be https (or localhost for testing)".into(),
        ));
    }
    validate_events(&body.events)?;
    let secret = generate_secret();
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let row = repo
        .create_endpoint(&body.url, &secret, &body.events)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": row.id,
        "url": row.url,
        "events": row.events,
        "enabled": row.enabled,
        // Shown once; stored hashed nowhere — the merchant keeps it.
        "secret": secret,
        "verify_hint": "verify X-Webhook-Signature with webhookkit::verify_hmac_sha256(raw_body, secret)",
    }))))
}

/// POST /api/v1/admin/webhooks/{id}/rotate — rotate the signing secret.
pub async fn rotate_secret(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let secret = generate_secret();
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let rotated = repo
        .rotate_secret(id, &secret)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !rotated {
        return Err(CoreError::BadRequest("endpoint not found".into()));
    }
    Ok(Json(ApiResponse::ok(json!({ "id": id, "secret": secret }))))
}

/// PATCH /api/v1/admin/webhooks/{id} — enable/disable.
pub async fn set_enabled(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let enabled = body
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| CoreError::BadRequest("enabled must be a boolean".into()))?;
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let updated = repo
        .set_enabled(id, enabled)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !updated {
        return Err(CoreError::BadRequest("endpoint not found".into()));
    }
    Ok(Json(ApiResponse::ok(
        json!({ "id": id, "enabled": enabled }),
    )))
}

/// DELETE /api/v1/admin/webhooks/{id}.
pub async fn delete_endpoint(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let deleted = repo
        .delete_endpoint(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !deleted {
        return Err(CoreError::BadRequest("endpoint not found".into()));
    }
    Ok(Json(ApiResponse::ok(json!({ "deleted": true }))))
}

/// GET /api/v1/admin/webhooks/{id}/deliveries — recent deliveries.
pub async fn list_deliveries(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<WebhookDeliveryRow>>>, CoreError> {
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let rows = repo
        .recent_deliveries(id, 50)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows)))
}

/// POST /api/v1/admin/webhooks/{id}/test — enqueue a signed test event.
pub async fn test_endpoint(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = MerchantWebhookRepo::new(state.pool().clone());
    let payload = json!({ "test": true, "message": "webhook test event" });
    repo.enqueue(id, "order.paid", &payload)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(json!({
        "enqueued": true,
        "note": "dispatcher delivers within its poll interval"
    }))))
}
