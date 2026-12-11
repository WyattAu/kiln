use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use ecom_email::templates::ContactNotificationData;
use serde::Deserialize;

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ContactRequest {
    pub name: String,
    pub email: String,
    pub subject: String,
    pub message: String,
}

/// POST /api/v1/contact
pub async fn send_contact(
    State(state): State<AppState>,
    Json(body): Json<ContactRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    tracing::info!(
        name = %body.name,
        email = %body.email,
        subject = %body.subject,
        "Contact form submission"
    );

    // Enqueue notification email to admin via the email queue
    if let Some(sender) = state.email_sender() {
        let data = ContactNotificationData {
            name: body.name.clone(),
            email: body.email.clone(),
            subject: body.subject.clone(),
            message: body.message,
        };
        let config = state.config();
        let recipient = if config.contact_email.is_empty() {
            config.admin_email.clone()
        } else {
            config.contact_email.clone()
        };

        let html_result = state.render_email(
            ecom_email::templates::template_names::CONTACT_NOTIFICATION,
            &data,
        );

        match html_result {
            Some(Ok(html)) => {
                if let Err(e) = sender
                    .send(&recipient, &format!("Contact: {}", data.subject), &html)
                    .await
                {
                    tracing::warn!(error = %e, "Failed to enqueue contact notification email");
                }
            }
            Some(Err(e)) => tracing::warn!(error = %e, "Failed to render contact template"),
            None => {
                tracing::warn!(
                    "Email globals not configured — skipping contact notification email"
                );
            }
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({"sent": true}))))
}
