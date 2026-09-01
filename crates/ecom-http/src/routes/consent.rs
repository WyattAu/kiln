//! GDPR/PECR consent receipts: immutable audit trail endpoint.
//!
//! `POST /api/v1/consent/receipt` — record a consent grant/withdrawal.
//! Called from the cookie banner, checkout consent checkboxes, and
//! account settings. Server-side evidence for DPIA compliance.

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use serde::Deserialize;
use uuid::Uuid;

use ecom_core::{ApiResponse, CoreError};

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ConsentReceiptRequest {
    pub consent_type: String,
    pub granted: bool,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default = "default_policy_version")]
    pub policy_version: String,
}

fn default_source() -> String {
    "cookie_banner".to_string()
}

fn default_policy_version() -> String {
    "v1".to_string()
}

const VALID_TYPES: &[&str] = &[
    "analytics",
    "marketing",
    "cookies_analytics",
    "cookies_marketing",
    "terms",
    "research_use",
    "age_verification",
];

/// `POST /api/v1/consent/receipt` — record consent evidence.
///
/// No auth required: the cookie banner fires before login. Email is
/// optional (anonymous browsing consent). IP is truncated to /24.
pub async fn record_consent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<ConsentReceiptRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if !VALID_TYPES.contains(&body.consent_type.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "Invalid consent_type. Valid: {}",
            VALID_TYPES.join(", ")
        )));
    }

    // Truncated IP for evidence (same privacy posture as checkout_sessions)
    let ip_truncated = headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
        .map(|ip| truncate_ip(&ip));

    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(256).collect::<String>());

    // Link to user if authenticated (cookie present) — opportunistically
    // captures the strongest audit linkage; unauthenticated consent is
    // still recorded with user_id = None.
    let user_id: Option<Uuid> = {
        use crate::middleware::auth::MaybeUser;
        use axum::extract::FromRequestParts;
        let (mut parts, _) = axum::http::Request::builder()
            .body(())
            .unwrap()
            .into_parts();
        parts.headers = headers.clone();
        MaybeUser::from_request_parts(&mut parts, &state)
            .await
            .ok()
            .and_then(|maybe| maybe.0)
            .map(|u| u.user_id.parse().ok())
            .flatten()
    };

    sqlx::query(
        "INSERT INTO consent_receipts (user_id, email, consent_type, granted, policy_version, source, ip_truncated, user_agent) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(user_id)
    .bind(body.email.as_deref().map(str::to_lowercase))
    .bind(&body.consent_type)
    .bind(body.granted)
    .bind(&body.policy_version)
    .bind(&body.source)
    .bind(ip_truncated.as_deref())
    .bind(user_agent.as_deref())
    .execute(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({"recorded": true}))))
}

/// Truncate an IP for privacy-preserving storage.
/// GET /api/v1/admin/analytics/consent — consent analytics for the admin panel.
#[allow(dead_code)] // Binary has its own consent_analytics endpoint
pub async fn consent_stats(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rows = sqlx::query_as::<_, (String, bool, i64)>(
        r"SELECT consent_type, granted, COUNT(*)::bigint
           FROM consent_receipts
          WHERE created_at > now() - INTERVAL '30 days'
          GROUP BY consent_type, granted
          ORDER BY consent_type, granted",
    )
    .fetch_all(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let consent_rows: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(ct, granted, count)| {
            serde_json::json!({"consent_type": ct, "granted": granted, "count": count})
        })
        .collect();

    Ok(Json(ApiResponse::ok(
        serde_json::json!({"breakdown": consent_rows}),
    )))
}

fn truncate_ip(ip: &str) -> String {
    use std::net::IpAddr;
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let o = v4.octets();
            format!("{}.{}.{}.0/24", o[0], o[1], o[2])
        }
        Ok(IpAddr::V6(v6)) => {
            let seg = v6.segments();
            format!("{:x}:{:x}:{:x}::/48", seg[0], seg[1], seg[2])
        }
        Err(_) => "unknown".to_string(),
    }
}
