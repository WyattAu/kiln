use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Deserialize, Serialize)]
pub struct CartItem {
    pub variant_id: Uuid,
    pub quantity: i32,
}

#[derive(Debug, Deserialize)]
pub struct UpsertCheckoutSessionRequest {
    pub email: String,
    pub cart: Vec<CartItem>,
    pub locale: String,
    pub display_currency: String,
    pub visitor_id: Option<String>,
    pub referrer: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_term: Option<String>,
    pub utm_content: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UpsertCheckoutSessionResponse {
    pub id: Uuid,
}

/// Truncate an IP for privacy-preserving storage: IPv4 -> /24, IPv6 -> /48.
/// Returns `None` when the input is not a parseable IP — the caller binds
/// NULL rather than a sentinel string, since the column is `inet` and
/// values like `"unknown"` fail the `$7::inet` cast (500).
fn truncate_ip(ip: &str) -> Option<String> {
    use std::net::IpAddr;
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let o = v4.octets();
            Some(format!("{}.{}.{}.0/24", o[0], o[1], o[2]))
        }
        Ok(IpAddr::V6(v6)) => {
            let seg = v6.segments();
            Some(format!("{:x}:{:x}:{:x}::/48", seg[0], seg[1], seg[2]))
        }
        Err(_) => None,
    }
}

pub async fn upsert_checkout_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<UpsertCheckoutSessionRequest>,
) -> Result<Json<ApiResponse<UpsertCheckoutSessionResponse>>, CoreError> {
    let email = body.email.trim().to_lowercase();
    if email.is_empty() || !email.contains('@') || !email.contains('.') {
        return Err(CoreError::Validation("Invalid email".into()));
    }
    if body.cart.is_empty() {
        return Err(CoreError::Validation("Cart is empty".into()));
    }

    let session_id = headers
        .get("x-session-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .unwrap_or_else(Uuid::new_v4);

    // Privacy: store a TRUNCATED IP (/24 IPv4, /48 IPv6) — sufficient for
    // abuse pattern analysis, insufficient to identify a household. The raw
    // IP was previously persisted verbatim alongside email + cart.
    let ip_address = headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
        .and_then(|ip| truncate_ip(&ip));

    let country = headers
        .get("cf-ipcountry")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let city = headers
        .get("cf-ipcity")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let cart_json = serde_json::to_value(&body.cart).unwrap_or(serde_json::json!([]));

    let row = state
        .checkout_session_repo()
        .upsert(
            &email,
            &cart_json,
            &body.locale,
            &body.display_currency,
            session_id,
            body.visitor_id.as_deref(),
            ip_address.as_deref(),
            country.as_deref(),
            city.as_deref(),
            None,
            None,
            body.referrer.as_deref(),
            body.utm_source.as_deref(),
            body.utm_medium.as_deref(),
            body.utm_campaign.as_deref(),
            body.utm_term.as_deref(),
            body.utm_content.as_deref(),
        )
        .await?;

    Ok(Json(ApiResponse::ok(UpsertCheckoutSessionResponse {
        id: row.id,
    })))
}
