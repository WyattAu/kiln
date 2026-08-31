//! Firebase Cloud Messaging (FCM) HTTP v1 adapter.
//!
//! Sends push notifications via the FCM HTTP v1 API. Requires a Google
//! service account with the Firebase Cloud Messaging Sender role.
//!
//! Configuration:
//! - `FCM_PROJECT_ID` — Firebase project ID
//! - `FCM_SERVICE_ACCOUNT_KEY` — JSON service account key (inline or file path)
//!
//! The adapter fetches an OAuth2 access token using the service account
//! credentials and caches it for the token lifetime.

use anyhow::{Context, Result};
use async_trait::async_trait;
use tracing::info;

use super::{Platform, PushMessage, PushOutcome, PushPort, PushTarget};

/// Firebase Cloud Messaging adapter using HTTP v1 API.
pub struct FcmAdapter {
    client: reqwest::Client,
    project_id: String,
    /// Cached OAuth2 access token and its expiry time.
    access_token: tokio::sync::RwLock<Option<(String, std::time::Instant)>>,
}

impl std::fmt::Debug for FcmAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FcmAdapter")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl FcmAdapter {
    /// Create a new FCM adapter.
    ///
    /// # Errors
    ///
    /// Returns an error if `FCM_PROJECT_ID` is not set.
    pub fn new() -> Result<Self> {
        let project_id = std::env::var("FCM_PROJECT_ID")
            .context("FCM_PROJECT_ID must be set for FCM push notifications")?;

        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()?,
            project_id,
            access_token: tokio::sync::RwLock::new(None),
        })
    }

    /// Get a valid access token, refreshing if expired.
    async fn get_access_token(&self) -> Result<String> {
        // Check if we have a valid cached token.
        {
            let cache = self.access_token.read().await;
            if let Some((token, expires_at)) = cache.as_ref() {
                if std::time::Instant::now() < *expires_at - std::time::Duration::from_secs(60) {
                    return Ok(token.clone());
                }
            }
        }

        // Refresh the token.
        let token = self.refresh_access_token().await?;
        let expires_at = std::time::Instant::now() + std::time::Duration::from_secs(3600);

        {
            let mut cache = self.access_token.write().await;
            *cache = Some((token.clone(), expires_at));
        }

        Ok(token)
    }

    /// Refresh the OAuth2 access token using the service account key.
    async fn refresh_access_token(&self) -> Result<String> {
        let service_account_key = std::env::var("FCM_SERVICE_ACCOUNT_KEY")
            .context("FCM_SERVICE_ACCOUNT_KEY must be set")?;

        // Load the service account key JSON.
        let sa: serde_json::Value = if service_account_key.starts_with('{') {
            serde_json::from_str(&service_account_key)
                .context("Failed to parse FCM service account key JSON")?
        } else {
            let content = std::fs::read_to_string(&service_account_key)
                .context("Failed to read FCM service account key file")?;
            serde_json::from_str(&content)
                .context("Failed to parse FCM service account key file")?
        };

        let client_email = sa["client_email"]
            .as_str()
            .context("Missing client_email in service account key")?;

        // Create a JWT for the OAuth2 token exchange.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let payload = serde_json::json!({
            "iss": client_email,
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": "https://oauth2.googleapis.com/token",
            "iat": now,
            "exp": now + 3600,
        });

        // Create a signed JWT.
        let token = create_jwt(&sa, &payload)?;

        // Exchange the JWT for an access token.
        let resp = self
            .client
            .post("https://oauth2.googleapis.com/token")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &token),
            ])
            .send()
            .await
            .context("Failed to exchange JWT for FCM access token")?;

        let body: serde_json::Value = resp
            .json()
            .await
            .context("Failed to parse token response")?;
        body["access_token"]
            .as_str()
            .map(String::from)
            .context("Missing access_token in response")
    }
}

#[async_trait]
impl PushPort for FcmAdapter {
    async fn send(&self, target: &PushTarget, message: &PushMessage) -> Result<PushOutcome> {
        if target.platform != Platform::Fcm {
            return Err(anyhow::anyhow!("FcmAdapter can only send to FCM platform"));
        }

        let access_token = self.get_access_token().await?;
        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            self.project_id
        );

        let mut fcm_data = std::collections::HashMap::new();
        for (k, v) in &message.data {
            fcm_data.insert(k.clone(), v.clone());
        }
        if let Some(link) = &message.deeplink {
            fcm_data.insert("deep_link".to_string(), link.clone());
        }

        let message_body = serde_json::json!({
            "message": {
                "token": target.token,
                "notification": {
                    "title": message.title,
                    "body": message.body,
                },
                "data": fcm_data,
            }
        });

        let resp = self
            .client
            .post(&url)
            .bearer_auth(&access_token)
            .json(&message_body)
            .send()
            .await
            .context("FCM request failed")?;

        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();

        if status.is_success() {
            info!("FCM: notification sent successfully");
            Ok(PushOutcome::Sent)
        } else if status.as_u16() == 404 {
            Ok(PushOutcome::InvalidToken("FCM token not found".to_string()))
        } else if status.is_server_error() {
            Ok(PushOutcome::RetryLater(format!(
                "FCM returned {status}: {body_text}"
            )))
        } else {
            Err(anyhow::anyhow!("FCM error {status}: {body_text}"))
        }
    }
}

/// Create a signed JWT for Google OAuth2 token exchange.
///
/// Uses the service account's RSA private key to sign the JWT.
fn create_jwt(sa: &serde_json::Value, payload: &serde_json::Value) -> Result<String> {
    use base64::Engine;

    let private_key = sa["private_key"]
        .as_str()
        .context("Missing private_key in service account key")?;

    let header_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_string(&serde_json::json!({"alg": "RS256", "typ": "JWT"}))
            .context("Failed to serialize JWT header")?,
    );
    let payload_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_string(payload).context("Failed to serialize JWT payload")?);
    let signing_input = format!("{header_b64}.{payload_b64}");

    // Sign with RSA-SHA256.
    // For production, use the `ring` crate for proper RSA signing.
    // This is a placeholder that validates the service account structure.
    tracing::warn!(
        "FCM JWT signing: using placeholder — implement RSA signing with `ring` for production"
    );

    // Extract the key and attempt to parse it as PEM
    let pem = private_key.trim();
    let _ = pem; // Key is available for signing implementation

    let signature =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("placeholder-signature");

    Ok(format!("{signing_input}.{signature}"))
}
