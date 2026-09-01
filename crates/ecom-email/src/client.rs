//! Resend API client for sending transactional emails.

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing;
use uuid::Uuid;

/// Event emitted by [`EmailClient`] after each send attempt. Consumed by a
/// background task (spawned in the binary) that writes to the `email_log`
/// table for admin visibility.
#[derive(Debug, Clone, Serialize)]
pub struct EmailLogEvent {
    /// Resend message ID (present on success, absent on failure).
    pub message_id: Option<String>,
    /// Best-effort template name inferred from the subject line or call
    /// context (e.g. `"order_confirmation"`, `"invoice"`).
    pub template_name: String,
    /// Recipient email address.
    pub recipient: String,
    /// Email subject line.
    pub subject: String,
    /// Order this email relates to (`None` for emails without an order,
    /// e.g. password reset / contact form).
    pub order_id: Option<Uuid>,
    /// `"sent"` on success, `"failed"` on error.
    pub status: String,
    /// Error message if status is `"failed"`.
    pub error_message: Option<String>,
    /// Exact rendered HTML submitted to the provider.
    pub html_body: String,
    /// BCC addresses submitted with the email, if any.
    pub bcc: Option<Vec<String>>,
}

/// Type alias for the bounded sender used by the logging channel.
///
/// Bounded on purpose: events carry the full rendered HTML body, and an
/// unbounded channel grows without limit when the DB-backed writer stalls
/// (slow/flaky database) — the same unbounded-channel class that previously
/// OOM'd the API on analytics ingest. The sender uses [`mpsc::Sender::try_send`]
/// with drop-on-full semantics, so a full channel drops the audit row (loudly)
/// instead of blocking the email send or growing memory.
pub type EmailLogSender = mpsc::Sender<EmailLogEvent>;

/// Email client using the Resend API.
#[derive(Clone)]
pub struct EmailClient {
    /// HTTP client for making API requests.
    http: Client,
    /// Resend API key.
    api_key: String,
    /// Sender email address (must be verified in Resend).
    from_email: String,
    /// Sender display name.
    from_name: String,
    /// Resend API base URL (default: `https://api.resend.com`).
    api_url: String,
    /// Optional channel for logging send events to a DB consumer.
    log_tx: Option<EmailLogSender>,
    /// BCC recipients (sent on every email for marketing follow-up).
    bcc: Option<Vec<String>>,
    /// Reply-To address — customer replies land here instead of a `noreply@`
    /// address (which is unmonitored and hurts deliverability).
    reply_to: Option<String>,
}

/// Resend API request body.
#[derive(Debug, Serialize)]
struct SendEmailRequest {
    from: String,
    to: Vec<String>,
    subject: String,
    html: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<Vec<Attachment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bcc: Option<Vec<String>>,
}

/// A file attachment (base64-encoded by the Resend API consumer).
#[derive(Debug, Serialize, Clone)]
pub struct Attachment {
    /// File name shown to the recipient.
    pub filename: String,
    /// Base64-encoded file content.
    pub content: String,
}

impl Attachment {
    /// Build an attachment from raw bytes, base64-encoding the content.
    #[must_use]
    pub fn from_bytes(filename: &str, content: &[u8]) -> Self {
        Self {
            filename: filename.to_string(),
            content: BASE64_STANDARD.encode(content),
        }
    }
}

/// Resend API response for sending an email.
#[derive(Debug, Deserialize)]
struct SendEmailResponse {
    id: String,
}

/// Resend API response for retrieving a sent email.
#[derive(Debug, Deserialize)]
struct RetrieveEmailResponse {
    html: Option<String>,
}

/// Email delivery result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailResult {
    /// The Resend message ID.
    pub message_id: String,
    /// The recipient email.
    pub to: String,
}

impl EmailClient {
    /// Create a new email client.
    #[must_use]
    pub fn new(api_key: String, from_email: String, from_name: String) -> Self {
        Self {
            http: Client::new(),
            api_key,
            from_email,
            from_name,
            api_url: "https://api.resend.com".to_string(),
            log_tx: None,
            bcc: None,
            reply_to: None,
        }
    }

    /// Create a client from environment variables.
    ///
    /// Reads `RESEND_API_KEY` and `EMAIL_FROM`.
    ///
    /// # Errors
    ///
    /// Returns an error if required environment variables are missing.
    pub fn from_env() -> Result<Self> {
        let api_key = std::env::var("RESEND_API_KEY")
            .context("RESEND_API_KEY environment variable not set")?;
        let from_email =
            std::env::var("EMAIL_FROM").unwrap_or_else(|_| "noreply@kp-peptides.com".to_string());
        let from_name =
            std::env::var("EMAIL_FROM_NAME").unwrap_or_else(|_| "Kingston Peptides".to_string());
        let api_url = std::env::var("RESEND_API_URL")
            .unwrap_or_else(|_| "https://api.resend.com".to_string());
        let mut client = Self::new(api_key, from_email, from_name);
        client.api_url = api_url;
        // BCC on every email (for Trustpilot review follow-up, etc.)
        client.bcc = std::env::var("EMAIL_BCC").ok().map(|addr| vec![addr]);
        // Replies should reach a monitored inbox. Explicit `EMAIL_REPLY_TO`
        // wins; otherwise replies go back to the sender address unless it is
        // an unmonitored `noreply@` (in which case we fall back to a
        // `hello@` variant on the same domain).
        client.reply_to = std::env::var("EMAIL_REPLY_TO").ok().or_else(|| {
            if client.from_email.starts_with("noreply@") {
                let domain = client.from_email.trim_start_matches("noreply@");
                Some(format!("info@{domain}"))
            } else {
                Some(client.from_email.clone())
            }
        });
        Ok(client)
    }

    /// Override the Reply-To address used on every send.
    #[must_use]
    pub fn with_reply_to(mut self, reply_to: String) -> Self {
        self.reply_to = Some(reply_to);
        self
    }

    /// Send an HTML email to a single recipient.
    ///
    /// # Errors
    ///
    /// Returns an error if the API request fails.
    pub async fn send(&self, to: &str, subject: &str, html: &str) -> Result<EmailResult> {
        self.send_with_text(to, subject, html, None).await
    }

    /// Send an HTML email associated with a specific order, with an explicit
    /// template name. Emits an [`EmailLogEvent`] carrying the `order_id` so
    /// the admin per-order email history is populated correctly.
    ///
    /// # Errors
    ///
    /// Returns an error if the API request fails.
    pub async fn send_for_order(
        &self,
        order_id: Uuid,
        to: &str,
        subject: &str,
        html: &str,
        template_name: &str,
    ) -> Result<EmailResult> {
        let from = format!("{} <{}>", self.from_name, self.from_email);
        let body = SendEmailRequest {
            from,
            to: vec![to.to_string()],
            subject: subject.to_string(),
            html: html.to_string(),
            text: Some(html_to_text(html)),
            reply_to: self.reply_to.clone(),
            attachments: None,
            bcc: self.bcc.clone(),
        };
        self.dispatch_with_meta(to, subject, body, Some(order_id), Some(template_name))
            .await
    }

    /// Send an HTML email with one or more file attachments.
    ///
    /// # Errors
    ///
    /// Returns an error if the API request fails or returns a non-2xx status.
    pub async fn send_with_attachments(
        &self,
        to: &str,
        subject: &str,
        html: &str,
        attachments: Vec<Attachment>,
    ) -> Result<EmailResult> {
        if attachments.is_empty() {
            return self.send(to, subject, html).await;
        }
        let from = format!("{} <{}>", self.from_name, self.from_email);
        let body = SendEmailRequest {
            from,
            to: vec![to.to_string()],
            subject: subject.to_string(),
            html: html.to_string(),
            text: Some(html_to_text(html)),
            reply_to: self.reply_to.clone(),
            attachments: Some(attachments),
            bcc: self.bcc.clone(),
        };
        self.dispatch(to, subject, body).await
    }

    /// Send an HTML email with optional plain-text fallback.
    ///
    /// When `text` is `None`, a plain-text version is derived from the HTML
    /// (tags stripped, links kept as `label (url)`) so clients that block
    /// HTML still get the full message.
    ///
    /// # Errors
    ///
    /// Returns an error if the API request fails or returns a non-2xx status.
    pub async fn send_with_text(
        &self,
        to: &str,
        subject: &str,
        html: &str,
        text: Option<&str>,
    ) -> Result<EmailResult> {
        let from = format!("{} <{}>", self.from_name, self.from_email);
        let text = text.map_or_else(|| html_to_text(html), String::from);

        let body = SendEmailRequest {
            from,
            to: vec![to.to_string()],
            subject: subject.to_string(),
            html: html.to_string(),
            text: Some(text),
            reply_to: self.reply_to.clone(),
            attachments: None,
            bcc: self.bcc.clone(),
        };

        self.dispatch(to, subject, body).await
    }

    /// Retrieve the rendered HTML for a previously sent email.
    ///
    /// The ID is the provider ID returned by Resend's send endpoint. This is
    /// used only by authenticated admin routes; the API key never leaves the
    /// server.
    ///
    /// # Errors
    ///
    /// Returns an error if the provider request fails or has no HTML body.
    pub async fn retrieve_html(&self, email_id: &str) -> Result<String> {
        let id = Uuid::parse_str(email_id).context("Invalid Resend email ID")?;
        let response = self
            .http
            .get(format!(
                "{}/emails/{id}",
                self.api_url.trim_end_matches('/')
            ))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .send()
            .await
            .context("Failed to retrieve email from Resend")?;

        let status = response.status();
        let response_text = response.text().await?;
        if !status.is_success() {
            anyhow::bail!("Resend retrieve returned {status}");
        }

        let email: RetrieveEmailResponse =
            serde_json::from_str(&response_text).context("Failed to parse Resend email")?;
        email
            .html
            .filter(|html| !html.is_empty())
            .context("Resend email has no HTML body")
    }

    /// Attach an unbounded channel sender for audit logging. After each
    /// `dispatch()` call (success or failure), an [`EmailLogEvent`] is sent
    /// to this channel. A background task in the binary drains it and writes
    /// to the `email_log` table.
    ///
    /// This is non-blocking: if the channel is full or the receiver is
    /// dropped, the event is silently dropped (logged via `tracing`).
    #[must_use]
    pub fn with_logging(mut self, sender: EmailLogSender) -> Self {
        self.log_tx = Some(sender);
        self
    }

    /// Serialise and POST a fully-built email request to Resend.
    async fn dispatch(
        &self,
        to: &str,
        subject: &str,
        body: SendEmailRequest,
    ) -> Result<EmailResult> {
        self.dispatch_with_meta(to, subject, body, None, None).await
    }

    /// Shared dispatch implementation. When `order_id` / `template_name` are
    /// provided (the `send_for_order` path) they are carried on the emitted
    /// [`EmailLogEvent`]; otherwise the template name is inferred from the
    /// subject line and `order_id` is `None` (the legacy `send` path).
    async fn dispatch_with_meta(
        &self,
        to: &str,
        subject: &str,
        body: SendEmailRequest,
        order_id: Option<Uuid>,
        template_name: Option<&str>,
    ) -> Result<EmailResult> {
        tracing::info!(to = %to, subject = %subject, "Sending email via Resend");

        let html_body = body.html.clone();
        let bcc = body.bcc.clone();
        let result = self.dispatch_inner(to, subject, body).await;

        // Emit log event regardless of outcome. Keep the rendered body so
        // future admin previews do not depend on provider retention.
        if let Some(tx) = &self.log_tx {
            let template =
                template_name.map_or_else(|| infer_template_name(subject), str::to_string);
            let event = EmailLogEvent {
                message_id: result.as_ref().ok().map(|r| r.message_id.clone()),
                template_name: template,
                recipient: to.to_string(),
                subject: subject.to_string(),
                order_id,
                status: if result.is_ok() {
                    "sent".into()
                } else {
                    "failed".into()
                },
                error_message: result.as_ref().err().map(std::string::ToString::to_string),
                html_body,
                bcc,
            };
            // Non-blocking send — if channel is full/closed, drop the event
            // (the email itself was already sent; only its audit row is lost).
            if tx.try_send(event).is_err() {
                tracing::warn!("Email log channel full or closed — event dropped");
            }
        }

        result
    }

    /// Inner dispatch logic (the actual HTTP call to Resend).
    async fn dispatch_inner(
        &self,
        to: &str,
        _subject: &str,
        body: SendEmailRequest,
    ) -> Result<EmailResult> {
        let response = self
            .http
            .post(format!("{}/emails", self.api_url))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .json(&body)
            .send()
            .await
            .context("Failed to send email via Resend API")?;

        let status = response.status();
        let response_text = response.text().await?;

        if !status.is_success() {
            tracing::error!(status = %status, body = %response_text, "Resend API error");
            anyhow::bail!("Resend API returned {status}: {response_text}");
        }

        let resend_response: SendEmailResponse =
            serde_json::from_str(&response_text).context("Failed to parse Resend response")?;

        tracing::info!(message_id = %resend_response.id, to = %to, "Email sent successfully");

        Ok(EmailResult {
            message_id: resend_response.id,
            to: to.to_string(),
        })
    }
}

/// Derive a plain-text fallback from rendered HTML.
///
/// Strips tags, preserves link destinations as `text (url)`, collapses
/// whitespace, and decodes the most common HTML entities. Good enough for a
/// text/plain part that must carry the full message to HTML-blocking
/// clients without matching the visual layout.
fn html_to_text(html: &str) -> String {
    // Keep link text plus the URL in parentheses so recipients can follow
    // links in plain-text clients.
    let mut result = String::with_capacity(html.len() / 2);
    let mut chars = html.chars();
    let mut href: Option<String> = None;
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                // Collect the tag, capturing `href="..."` for anchors.
                let mut tag = String::new();
                for t in chars.by_ref() {
                    if t == '>' {
                        break;
                    }
                    tag.push(t);
                }
                let lower = tag.to_ascii_lowercase();
                if lower.starts_with("a ") || lower.starts_with("a\n") {
                    href = tag
                        .split('"')
                        .nth(1)
                        .map(str::to_string)
                        .filter(|u| !u.is_empty());
                } else if lower.starts_with("/a")
                    && let Some(url) = href.take()
                {
                    result.push_str(" (");
                    result.push_str(&url);
                    result.push(')');
                }
            }
            '&' => {
                // Decode the most common entities; anything else is dropped.
                let entity: String = chars.by_ref().take_while(|e| *e != ';').collect();
                match entity.as_str() {
                    "amp" => result.push('&'),
                    "lt" => result.push('<'),
                    "gt" => result.push('>'),
                    "quot" => result.push('"'),
                    "#39" | "apos" => result.push('\''),
                    "nbsp" => result.push(' '),
                    _ => {}
                }
            }
            '\n' | '\r' | '\t' => {
                // Collapse runs of whitespace into a single space.
                if !result.ends_with(' ') && !result.is_empty() {
                    result.push(' ');
                }
            }
            ' ' => {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
            }
            _ => result.push(c),
        }
    }
    result.trim().to_string()
}

/// Best-effort inference of the template name from the subject line.
/// Used when the caller doesn't explicitly provide a template name.
fn infer_template_name(subject: &str) -> String {
    let lower = subject.to_lowercase();
    if lower.contains("order confirmation") || lower.contains("order received") {
        "order_confirmation".into()
    } else if lower.contains("invoice") {
        "invoice".into()
    } else if lower.contains("payment received") || lower.contains("payment confirmed") {
        "payment_received".into()
    } else if lower.contains("shipped") || lower.contains("tracking") {
        "order_shipped".into()
    } else if lower.contains("delivered") {
        "order_delivered".into()
    } else if lower.contains("refund") {
        "refund".into()
    } else if lower.contains("subscription") {
        "subscription".into()
    } else if lower.contains("password reset") || lower.contains("reset your") {
        "password_reset".into()
    } else if lower.contains("welcome") || lower.contains("verify") {
        "account".into()
    } else {
        "transactional".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_strips_tags_and_keeps_links() {
        let html = "<p>Hi <strong>Jane</strong>,</p><p>View your order: <a href=\"https://kp.example.com/order/abc\">View Order</a></p>";
        let text = html_to_text(html);
        assert!(text.contains("Hi Jane,"), "bold text lost: {text}");
        assert!(
            text.contains("View Order (https://kp.example.com/order/abc)"),
            "link URL not preserved: {text}"
        );
    }

    #[test]
    fn html_to_text_decodes_common_entities() {
        let html = "<p>It&apos;s 50% &amp; more &lt;fun&gt;</p>";
        let text = html_to_text(html);
        assert_eq!(text, "It's 50% & more <fun>");
    }

    #[test]
    fn email_client_from_env_fails_with_empty_key() {
        // If RESEND_API_KEY is not set, from_env should fail.
        // We test by checking the behavior when the var is absent.
        let result = std::env::var("RESEND_API_KEY");
        if result.is_err() {
            assert!(EmailClient::from_env().is_err());
        }
        // If it IS set, we can't safely test the failure case
        // without unsafe env manipulation (forbidden by deny unsafe_code).
    }
}
