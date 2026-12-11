//! Email engagement tracking: click-through redirect + open pixel.
//!
//! `GET /api/v1/email/click/{token}` — HMAC-signed redirect that records
//! the click before forwarding to the destination URL.
//!
//! `GET /api/v1/email/open/{token}` — 1×1 transparent pixel that records
//! the email open.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use sha2::{Digest, Sha256};

use crate::state::AppState;

const PIXEL: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xff, 0xff, 0xff, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
];

/// `GET /api/v1/email/click/{token}` — tracked redirect.
///
/// Token format: `{base64_url(email|url|hmac)}`. The HMAC prevents
/// tampering; the redirect is instant (302) after recording.
pub async fn track_click(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(token): Path<String>,
) -> Response {
    let Some((email, url)) = decode_click_token(&token, &state.config().jwt_secret) else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    let ip = headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string());

    let _ = sqlx::query(
        "INSERT INTO analytics_events (id, session_id, visitor_id, ts, type, properties, is_bot) \
         VALUES (gen_random_uuid(), 'email_click', 'email', now(), 'email_clicked', $1, false)",
    )
    .bind(serde_json::json!({
        "email_hash": hash_email(&email),
        "url": url,
        "source": "email_click",
        "ip_prefix": ip.map(|i| i.split('.').take(3).collect::<Vec<_>>().join(".")),
    }))
    .execute(state.pool())
    .await;

    Redirect::to(&url).into_response()
}

/// `GET /api/v1/email/open/{token}` — 1×1 tracking pixel.
pub async fn track_open(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    // Token is just the hashed email — we don't need to decode it,
    // just record that SOMETHING was opened.
    let _ = sqlx::query(
        "INSERT INTO analytics_events (id, session_id, visitor_id, ts, type, properties, is_bot) \
         VALUES (gen_random_uuid(), 'email_open', 'email', now(), 'email_opened', $1, false)",
    )
    .bind(serde_json::json!({"token_hash": &token[..token.len().min(32)]}))
    .execute(state.pool())
    .await;

    (
        [
            (header::CONTENT_TYPE, "image/gif"),
            (header::CACHE_CONTROL, "no-store, no-cache"),
        ],
        PIXEL,
    )
        .into_response()
}

/// Build a click-tracking token for an email link.
#[must_use]
/// Build a click-tracking token for an email link.
/// Used by the email templating layer to wrap outbound links.
#[allow(dead_code)] // Will be consumed by ecom-email when link wrapping ships
pub fn build_click_token(email: &str, url: &str, secret: &str) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let payload = format!("{email}|{url}");
    let hmac_sig = hmac_sha256(payload.as_bytes(), secret.as_bytes());
    let signed = format!("{payload}|{hmac_sig}");
    URL_SAFE_NO_PAD.encode(signed.as_bytes())
}

fn decode_click_token(token: &str, secret: &str) -> Option<(String, String)> {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let decoded = URL_SAFE_NO_PAD.decode(token).ok()?;
    let signed = String::from_utf8(decoded).ok()?;
    let parts: Vec<&str> = signed.split('|').collect();
    if parts.len() != 3 {
        return None;
    }
    let (email, url, sig) = (parts[0], parts[1], parts[2]);
    let expected = hmac_sha256(format!("{email}|{url}").as_bytes(), secret.as_bytes());
    if sig != expected {
        return None;
    }
    Some((email.to_string(), url.to_string()))
}

fn hmac_sha256(data: &[u8], key: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let Ok(mut mac) = <Hmac<Sha256> as Mac>::new_from_slice(key) else {
        return String::new();
    };
    mac.update(data);
    let result = mac.finalize().into_bytes();
    result.iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

fn hash_email(email: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(email.to_lowercase().as_bytes());
    let result = hasher.finalize();
    result.iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}
