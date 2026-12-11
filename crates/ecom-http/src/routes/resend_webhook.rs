//! Resend delivery-event webhook.
//!
//! - `POST /api/v1/resend/webhook` — Svix-signed events from Resend
//!   (`email.delivered`, `email.bounced`, `email.complained`,
//!   `email.delivery_delayed`). Updates `email_log.delivery_status` /
//!   `bounce_reason` by matching the provider id, and suppresses the
//!   recipient address in `email_suppressions` on `bounced` / `complained`.
//!
//! Requires `RESEND_WEBHOOK_SECRET` (from the Resend dashboard webhook
//! settings). Unknown or unhandled event types are acknowledged with 200 so
//! Resend does not retry them; unknown provider ids are likewise
//! acknowledged (the log row may have been pruned).

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use ecom_core::CoreError;
use ecom_db::repositories::email_suppression_repo::EmailSuppressionRepo;
use serde_json::Value;
use svix::webhooks::Webhook;

/// POST /api/v1/resend/webhook
pub async fn webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, CoreError> {
    let secret = state.config().resend_webhook_secret.as_str();
    if secret.is_empty() {
        return Err(CoreError::Internal(anyhow::anyhow!(
            "Resend webhook secret not configured"
        )));
    }

    let verifier =
        Webhook::new(secret).map_err(|_| CoreError::BadRequest("Invalid webhook secret".into()))?;
    verifier
        .verify(&body, &headers)
        .map_err(|_| CoreError::Unauthorized)?;

    let event: Value = serde_json::from_slice(&body)
        .map_err(|_| CoreError::BadRequest("Invalid webhook JSON".into()))?;

    let Some((status, provider_ids, bounce_reason)) = parse_event(&event) else {
        return Ok(StatusCode::OK);
    };

    let repo = state.email_log_repo();
    let mut matched_id = None;
    for id in &provider_ids {
        let updated = repo
            .update_delivery_status(id, &status, bounce_reason.as_deref())
            .await?;
        if updated > 0 {
            matched_id = Some(id.clone());
            break;
        }
    }

    let Some(matched_id) = matched_id else {
        tracing::warn!(
            provider_ids = ?provider_ids,
            status,
            "resend webhook: no matching email_log row"
        );
        return Ok(StatusCode::OK);
    };

    // A hard bounce or a spam complaint must stop future sends to the address.
    // The payload carries only provider ids, so the recipient comes from the
    // row just matched. Delivered/delayed events never suppress.
    if suppresses_recipient(&status) {
        match repo.recipient_for_provider_id(&matched_id).await? {
            Some(recipient) if !recipient.trim().is_empty() => {
                let suppressions = EmailSuppressionRepo::new(state.pool().clone());
                suppressions.suppress(recipient.trim()).await?;
                tracing::info!(
                    provider_id = %matched_id,
                    status,
                    "resend webhook: address suppressed"
                );
            }
            _ => tracing::warn!(
                provider_id = %matched_id,
                status,
                "resend webhook: suppression skipped, matched row has no recipient"
            ),
        }
    }

    Ok(StatusCode::OK)
}

/// Whether a delivery outcome must also suppress the recipient address.
///
/// `bounced` (mailbox does not exist) and `complained` (marked as spam) both
/// mean the next message damages sender reputation and lands in spam, so the
/// address joins `email_suppressions` — the same table the one-click
/// unsubscribe writes. Everything else (`delivered`, `delayed`) is
/// informational.
fn suppresses_recipient(status: &str) -> bool {
    matches!(status, "bounced" | "complained")
}

use crate::state::AppState;

/// Outcome extracted from a Resend webhook payload: the delivery status,
/// candidate provider ids in match order, and the bounce diagnostic (if any).
///
/// Resend payloads carry two ids: `data.email_id` is the send-API `id` we
/// store in `email_log.message_id`, while `data.message_id` is the RFC
/// Message-ID header. Older payloads may use `message_id` for the API id,
/// so both are returned as candidates.
#[must_use]
fn parse_event(event: &Value) -> Option<(String, Vec<String>, Option<String>)> {
    let event_type = event.get("type")?.as_str()?;
    let data = event.get("data")?;

    let status = match event_type {
        "email.delivered" => "delivered",
        "email.bounced" => "bounced",
        "email.complained" => "complained",
        "email.delivery_delayed" => "delayed",
        _ => return None,
    };

    let mut ids: Vec<String> = Vec::with_capacity(2);
    for key in ["email_id", "message_id"] {
        if let Some(id) = data
            .get(key)
            .and_then(Value::as_str)
            .filter(|id| !ids.iter().any(|seen| seen == id))
        {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return None;
    }

    let bounce_reason = data
        .pointer("/bounce/message")
        .and_then(Value::as_str)
        .map(str::to_string);

    Some((status.to_string(), ids, bounce_reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn delivered_event_yields_status_and_email_id_first() {
        let event = json!({
            "type": "email.delivered",
            "data": {
                "email_id": "56761188-7520-42d8-8898-ff6fc54ce618",
                "message_id": "<111-222-333@email.example.com>"
            }
        });
        let (status, ids, bounce) = parse_event(&event).unwrap();
        assert_eq!(status, "delivered");
        assert_eq!(
            ids,
            vec![
                "56761188-7520-42d8-8898-ff6fc54ce618",
                "<111-222-333@email.example.com>"
            ]
        );
        assert_eq!(bounce, None);
    }

    #[test]
    fn bounced_event_carries_bounce_message() {
        let event = json!({
            "type": "email.bounced",
            "data": {
                "email_id": "abc",
                "bounce": { "message": "hard bounce", "type": "Permanent" }
            }
        });
        let (status, _, bounce) = parse_event(&event).unwrap();
        assert_eq!(status, "bounced");
        assert_eq!(bounce.as_deref(), Some("hard bounce"));
    }

    #[test]
    fn unhandled_event_types_return_none() {
        assert!(
            parse_event(&json!({ "type": "email.opened", "data": { "email_id": "x" } })).is_none()
        );
        assert!(
            parse_event(&json!({ "type": "email.clicked", "data": { "email_id": "x" } })).is_none()
        );
        assert!(
            parse_event(&json!({ "type": "email.sent", "data": { "email_id": "x" } })).is_none()
        );
    }

    #[test]
    fn missing_ids_or_data_return_none() {
        assert!(parse_event(&json!({ "type": "email.delivered" })).is_none());
        assert!(parse_event(&json!({ "type": "email.delivered", "data": {} })).is_none());
        assert!(parse_event(&json!({ "data": { "email_id": "x" } })).is_none());
    }

    #[test]
    fn bounce_and_complaint_suppress_the_recipient() {
        assert!(suppresses_recipient("bounced"));
        assert!(suppresses_recipient("complained"));
    }

    #[test]
    fn delivered_delayed_and_unknown_statuses_do_not_suppress() {
        assert!(!suppresses_recipient("delivered"));
        assert!(!suppresses_recipient("delayed"));
        assert!(!suppresses_recipient(""));
        assert!(!suppresses_recipient("opened"));
    }

    #[test]
    fn duplicate_ids_are_deduped() {
        let event = json!({
            "type": "email.complained",
            "data": { "email_id": "same", "message_id": "same" }
        });
        let (_, ids, _) = parse_event(&event).unwrap();
        assert_eq!(ids, vec!["same"]);
    }
}
