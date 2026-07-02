//! Notification-preference routes (customer-authenticated).
//!
//! - `GET   /api/v1/notifications/preferences` — fetch current preferences.
//! - `PATCH /api/v1/notifications/preferences` — partial update.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::notification_prefs_repo::{
    NotificationPrefsRow, UpdateNotificationPrefs,
};
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// Parse the string user-id from the JWT into a `Uuid`.
fn parse_user_id(auth: &AuthUser) -> Result<Uuid, CoreError> {
    Uuid::parse_str(&auth.user_id).map_err(|_| CoreError::BadRequest("Invalid user ID".into()))
}

/// GET /api/v1/notifications/preferences — fetch the user's notification preferences.
pub async fn get_preferences(
    auth: AuthUser,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<NotificationPrefsRow>>, CoreError> {
    let user_id = parse_user_id(&auth)?;
    let prefs = state.notification_prefs().get_or_create(user_id).await?;
    Ok(Json(ApiResponse::ok(prefs)))
}

/// PATCH /api/v1/notifications/preferences — update individual preference toggles.
pub async fn update_preferences(
    auth: AuthUser,
    State(state): State<AppState>,
    Json(body): Json<UpdateNotificationPrefs>,
) -> Result<Json<ApiResponse<NotificationPrefsRow>>, CoreError> {
    let user_id = parse_user_id(&auth)?;

    // Order confirmations and shipping notifications cannot be disabled
    // (legal/operational requirement — customers must always receive these).
    if matches!(body.order_confirmations, Some(false)) {
        return Err(CoreError::BadRequest(
            "Order confirmation emails cannot be disabled".into(),
        ));
    }
    if matches!(body.shipping_notifications, Some(false)) {
        return Err(CoreError::BadRequest(
            "Shipping notification emails cannot be disabled".into(),
        ));
    }

    let prefs = state.notification_prefs().update(user_id, body).await?;
    Ok(Json(ApiResponse::ok(prefs)))
}
