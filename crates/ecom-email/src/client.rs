//! Resend API client for sending transactional emails.

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tracing;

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
    attachments: Option<Vec<Attachment>>,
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

/// Resend API response.
#[derive(Debug, Deserialize)]
struct SendEmailResponse {
    id: String,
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
    ///
    /// # Arguments
    ///
    /// * `api_key` - Resend API key (`re_xxx`)
    /// * `from_email` - Verified sender email
    /// * `from_name` - Display name for the sender
    #[must_use]
    pub fn new(api_key: String, from_email: String, from_name: String) -> Self {
        Self {
            http: Client::new(),
            api_key,
            from_email,
            from_name,
            api_url: "https://api.resend.com".to_string(),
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
        Ok(client)
    }

    /// Send an HTML email to a single recipient.
    ///
    /// # Errors
    ///
    /// Returns an error if the API request fails.
    pub async fn send(&self, to: &str, subject: &str, html: &str) -> Result<EmailResult> {
        self.send_with_text(to, subject, html, None).await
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
            text: None,
            attachments: Some(attachments),
        };
        self.dispatch(to, subject, body).await
    }

    /// Send an HTML email with optional plain-text fallback.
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

        let body = SendEmailRequest {
            from,
            to: vec![to.to_string()],
            subject: subject.to_string(),
            html: html.to_string(),
            text: text.map(String::from),
            attachments: None,
        };

        self.dispatch(to, subject, body).await
    }

    /// Serialise and POST a fully-built email request to Resend.
    async fn dispatch(
        &self,
        to: &str,
        subject: &str,
        body: SendEmailRequest,
    ) -> Result<EmailResult> {
        tracing::info!(to = %to, subject = %subject, "Sending email via Resend");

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

#[cfg(test)]
mod tests {
    use super::*;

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
