//! Admin email log routes.
//!
//! - `GET /api/v1/admin/emails` — list emails with filters + pagination.
//! - `GET /api/v1/admin/emails/{id}` — single email detail.
//! - `GET /api/v1/admin/orders/{id}/emails` — all emails for an order.

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct EmailListQuery {
    pub template: Option<String>,
    pub recipient: Option<String>,
    pub status: Option<String>,
    pub order_id: Option<Uuid>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    /// Sent-at window (RFC 3339), inclusive.
    #[serde(default)]
    pub from: Option<chrono::DateTime<chrono::Utc>>,
    /// Sent-at window upper bound (RFC 3339), inclusive.
    #[serde(default)]
    pub to: Option<chrono::DateTime<chrono::Utc>>,
    /// Exclude internal/test recipients (emails ending in `@kingstonpeptides.com`,
    /// `@test.com`, or `@t.local` synthetic test domains).
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedEmails {
    pub emails: Vec<serde_json::Value>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// GET /api/v1/admin/emails — list email log entries with optional filters.
pub async fn list_emails(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(query): Query<EmailListQuery>,
) -> Result<Json<ApiResponse<PaginatedEmails>>, CoreError> {
    let filters = ecom_db::repositories::email_log_repo::EmailLogFilters {
        template: query.template,
        recipient: query.recipient,
        status: query.status,
        order_id: query.order_id,
        page: query.page,
        per_page: query.per_page,
        from: query.from,
        to: query.to,
        exclude_test: query.exclude_test,
    };

    let (rows, total) = state.email_log_repo().list(&filters).await?;

    let emails: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "id": r.id,
                "message_id": r.message_id,
                "template_name": r.template_name,
                "recipient": r.recipient,
                "subject": r.subject,
                "order_id": r.order_id,
                "status": r.status,
                "attempts": r.attempts,
                "error_message": r.error_message,
                "sent_at": r.sent_at,
                "metadata": r.metadata,
                "delivery_status": r.delivery_status,
                "bounce_reason": r.bounce_reason,
            })
        })
        .collect();

    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(50).min(200);

    Ok(Json(ApiResponse::ok(PaginatedEmails {
        emails,
        total,
        page: i64::from(page),
        per_page: i64::from(per_page),
    })))
}

/// GET /api/v1/admin/emails/{id} — single email detail.
pub async fn get_email(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let row = state
        .email_log_repo()
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Email not found".into()))?;

    // New rows contain the exact HTML locally. Legacy rows can be hydrated
    // from Resend while its retention window still includes the message.
    let mut html_body = row.html_body.clone();
    let mut preview_source = html_body.as_ref().map(|_| "local");
    if html_body.is_none()
        && row.status == "sent"
        && let (Some(message_id), Some(client)) = (row.message_id.as_deref(), state.email_client())
    {
        match client.retrieve_html(message_id).await {
            Ok(html) => {
                if let Err(error) = state.email_log_repo().set_html_body(row.id, &html).await {
                    tracing::warn!(error = %error, email_id = %row.id, "Failed to cache retrieved email HTML");
                }
                html_body = Some(html);
                preview_source = Some("resend");
            }
            Err(error) => {
                tracing::debug!(error = %error, email_id = %row.id, "Email HTML unavailable from Resend");
            }
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": row.id,
        "message_id": row.message_id,
        "template_name": row.template_name,
        "recipient": row.recipient,
        "subject": row.subject,
        "order_id": row.order_id,
        "status": row.status,
        "attempts": row.attempts,
        "error_message": row.error_message,
        "sent_at": row.sent_at,
        "metadata": row.metadata,
        "delivery_status": row.delivery_status,
        "bounce_reason": row.bounce_reason,
        "html_body": html_body,
        "preview_source": preview_source,
    }))))
}

/// GET /api/v1/admin/orders/{id}/emails — all emails for a specific order.
pub async fn list_order_emails(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(order_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rows = state.email_log_repo().list_by_order(order_id).await?;

    let emails: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "id": r.id,
                "message_id": r.message_id,
                "template_name": r.template_name,
                "recipient": r.recipient,
                "subject": r.subject,
                "status": r.status,
                "created_at": r.sent_at,
                "sent_at": r.sent_at,
                "delivery_status": r.delivery_status,
                "bounce_reason": r.bounce_reason,
            })
        })
        .collect();

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "emails": emails }),
    )))
}
