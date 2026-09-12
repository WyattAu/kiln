//! Per-order customer ↔ vendor chat (feature: marketplace pilot).
//!
//! Window: opens when the order leaves `pending_payment`, closes 24 h
//! after collection. Customer authenticates by order token (capability,
//! same as the tracker); staff by admin/vendor auth. Rate limits per
//! token. Live updates ride the realtime hub topic `chat:order:{id}`;
//! the poll fallback here is the same pattern as the tracker.

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use std::time::{Duration, Instant};
use uuid::Uuid;

use ecom_core::{ApiResponse, CoreError};

use crate::middleware::auth::{AuthUser, VendorScope};
use crate::state::AppState;

static CHAT_ATTEMPTS: std::sync::LazyLock<dashmap::DashMap<String, Vec<Instant>>> =
    std::sync::LazyLock::new(dashmap::DashMap::new);
const CHAT_WINDOW: Duration = Duration::from_hours(1);
const CHAT_MAX_PER_HOUR: usize = 30;

#[derive(Debug, Deserialize)]
pub struct ChatPost {
    /// 1–2000 chars; trimmed.
    pub body: String,
}

fn rate_limited(token: &Uuid) -> bool {
    let now = Instant::now();
    let mut attempts = CHAT_ATTEMPTS.entry(token.to_string()).or_default();
    attempts.retain(|t| now.duration_since(*t) < CHAT_WINDOW);
    if attempts.len() >= CHAT_MAX_PER_HOUR {
        return true;
    }
    attempts.push(now);
    false
}

fn chat_open(order_status: &str) -> bool {
    matches!(
        order_status,
        "paid" | "processing" | "ready_for_collection" | "collected" | "dispatched" | "en_route"
    )
}

/// `GET /orders/{token}/chat` — customer thread, oldest first.
///
/// # Errors
///
/// 404 unknown token; 400 when the order can no longer be chatted about.
pub async fn get_customer_chat(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    if !chat_open(&order.status) {
        return Err(CoreError::BadRequest(
            "Chat is closed for this order".into(),
        ));
    }
    let messages = ecom_db::repositories::chat_repo::list_for_order(state.pool(), order.id, 200)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "messages": messages,
        "open": true,
    }))))
}

/// `POST /orders/{token}/chat` — customer sends a message.
///
/// # Errors
///
/// 400 closed/empty body; 404 unknown token; 429 rate-limited.
pub async fn post_customer_chat(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
    Json(body): Json<ChatPost>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    if !chat_open(&order.status) {
        return Err(CoreError::BadRequest(
            "Chat is closed for this order".into(),
        ));
    }
    if rate_limited(&token) {
        return Err(CoreError::BadRequest(
            "Too many messages — try again in a little while".into(),
        ));
    }
    let text = body.body.trim();
    if text.is_empty() {
        return Err(CoreError::BadRequest("Message is empty".into()));
    }
    if text.len() > 2000 {
        return Err(CoreError::BadRequest(
            "Message too long (2000 characters max)".into(),
        ));
    }
    let id = ecom_db::repositories::chat_repo::insert_customer(state.pool(), order.id, text)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    #[cfg(feature = "realtime")]
    publish(state.realtime_hub(), order.id, id, "customer", text).await;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": id, "role": "customer",
    }))))
}

/// `GET /admin/orders/{id}/chat` — staff thread view (vendor-scoped:
/// vendor staff only see their own orders' threads; marks the thread
/// read, driving the unread counters).
///
/// # Errors
///
/// 404 unknown order; 403 foreign vendor order; 500 on DB failure.
pub async fn get_admin_chat(
    _auth: VendorScope,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    ensure_chat_visible(&state, _auth.0, id).await?;
    let messages = ecom_db::repositories::chat_repo::list_for_order(state.pool(), id, 200)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let _ = ecom_db::repositories::chat_repo::mark_staff_read(state.pool(), id).await;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "messages": messages,
        "open": true,
    }))))
}

/// Vendor-staff may only touch their own vendor's threads; admins
/// (scope `None`) see everything.
async fn ensure_chat_visible(
    state: &AppState,
    vendor_scope: Option<Uuid>,
    order_id: Uuid,
) -> Result<(), CoreError> {
    let Some(vid) = vendor_scope else {
        return Ok(());
    };
    let owner: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT vendor_id FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    match owner {
        Some((Some(v),)) if v == vid => Ok(()),
        _ => Err(CoreError::Forbidden("Not your order".into())),
    }
}

/// `GET /admin/chat/unread` — per-order unread customer-message counts
/// for the board badges (vendor-scoped).
pub async fn unread_counts(
    _auth: VendorScope,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let counts: Vec<(uuid::Uuid, i64)> = match _auth.0 {
        Some(vid) => {
            sqlx::query_as(
                r"SELECT m.order_id, COUNT(*)::bigint
                     FROM order_chat_messages m
                     JOIN orders o ON o.id = m.order_id
                    WHERE m.sender_role = 'customer'
                      AND m.hidden = false
                      AND o.vendor_id = $1
                      AND o.status IN ('paid', 'processing', 'ready_for_collection', 'pending_payment')
                      AND (o.chat_staff_read_at IS NULL OR m.created_at > o.chat_staff_read_at)
                    GROUP BY m.order_id",
            )
            .bind(vid)
            .fetch_all(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
        }
        None => {
            ecom_db::repositories::chat_repo::unread_counts(state.pool())
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
        }
    };
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "unread": counts.into_iter().map(|(id, n)| {
            serde_json::json!({ "order_id": id, "count": n })
        }).collect::<Vec<_>>(),
    }))))
}

/// `POST /admin/orders/{id}/chat` — staff reply (vendor-scoped).
///
/// # Errors
///
/// 400 closed/empty; 403 foreign vendor order; 500 on DB failure.
pub async fn post_admin_chat(
    auth: AuthUser,
    scope: VendorScope,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ChatPost>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let text = body.body.trim();
    if text.is_empty() {
        return Err(CoreError::BadRequest("Message is empty".into()));
    }
    if text.len() > 2000 {
        return Err(CoreError::BadRequest(
            "Message too long (2000 characters max)".into(),
        ));
    }
    ensure_chat_visible(&state, scope.0, id).await?;
    let user_id = uuid::Uuid::parse_str(&auth.user_id).ok();
    let message_id =
        ecom_db::repositories::chat_repo::insert_staff(state.pool(), id, user_id, text)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    let _ = ecom_db::repositories::chat_repo::mark_staff_read(state.pool(), id).await;
    #[cfg(feature = "realtime")]
    publish(state.realtime_hub(), id, message_id, "vendor", text).await;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": message_id, "role": "vendor",
    }))))
}

#[cfg(feature = "realtime")]
async fn publish(
    #[allow(clippy::used_underscore_binding)] hub: Option<&std::sync::Arc<ecom_realtime::Hub>>,
    order_id: Uuid,
    message_id: Uuid,
    role: &str,
    body: &str,
) {
    if let Some(hub) = hub {
        let payload = serde_json::json!({
            "type": "chat.message",
            "order_id": order_id,
            "message_id": message_id,
            "role": role,
            "preview": body.chars().take(120).collect::<String>(),
        });
        hub.publish(&format!("chat:order:{order_id}"), "chat.message", payload)
            .await;
    }
}
