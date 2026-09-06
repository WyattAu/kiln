//! Web Push subscription endpoints (customers + couriers).
//!
//! `POST /api/v1/push/subscribe` stores a browser subscription against
//! the account (customer) or the rider profile (approved courier).
//! `DELETE /api/v1/push/unsubscribe` removes it.

use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct PushKeys {
    #[serde(default)]
    pub p256dh: String,
    #[serde(default)]
    pub auth: String,
}

#[derive(Debug, Deserialize)]
pub struct SubscribeRequest {
    pub endpoint: String,
    #[serde(default)]
    pub keys: Option<PushKeys>,
    /// Flat alternates (some clients POST p256dh/auth at top level).
    #[serde(default)]
    pub p256dh: Option<String>,
    #[serde(default)]
    pub auth: Option<String>,
}

/// `POST /push/subscribe` — store a browser push subscription.
pub async fn subscribe(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<SubscribeRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.endpoint.trim().is_empty() {
        return Err(CoreError::BadRequest("endpoint required".into()));
    }
    let keys = body.keys.unwrap_or_else(|| PushKeys {
        p256dh: body.p256dh.clone().unwrap_or_default(),
        auth: body.auth.clone().unwrap_or_default(),
    });
    if keys.p256dh.is_empty() || keys.auth.is_empty() {
        return Err(CoreError::BadRequest(
            "p256dh and auth keys required".into(),
        ));
    }
    let user_id: Uuid = auth.user_id.parse().map_err(|_| CoreError::Unauthorized)?;

    // Rider subscriptions attach to the rider profile; everyone else to
    // the user row. Pending riders may subscribe (they get offers only
    // once approved — the sender filters on approval).
    let (uid, rid) = if auth.role == ecom_core::enums::UserRole::Rider {
        match ecom_db::repositories::rider_repo::RiderProfileRepo::new(state.pool().clone())
            .get_by_user_id(user_id)
            .await
        {
            Ok(Some(profile)) => (None, Some(profile.id)),
            _ => (Some(user_id), None),
        }
    } else {
        (Some(user_id), None)
    };

    ecom_db::repositories::push_repo::PushSubscriptionRepo::new(state.pool().clone())
        .subscribe(
            uid,
            rid,
            body.endpoint.trim(),
            &keys.p256dh,
            &keys.auth,
            None,
        )
        .await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "subscribed": true,
        "kind": if rid.is_some() { "rider" } else { "user" },
    }))))
}

#[derive(Debug, Deserialize)]
pub struct UnsubscribeRequest {
    pub endpoint: String,
}

/// `DELETE /push/unsubscribe` — remove a subscription.
pub async fn unsubscribe(
    _auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<UnsubscribeRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let removed = ecom_db::repositories::push_repo::PushSubscriptionRepo::new(state.pool().clone())
        .unsubscribe(body.endpoint.trim())
        .await?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "removed": removed }),
    )))
}
