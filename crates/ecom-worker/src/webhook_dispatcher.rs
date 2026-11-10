//! Outbound merchant webhook dispatcher (G-PLATFORM-01).
//!
//! Polls `merchant_webhook_deliveries` for due attempts and POSTs
//! signed payloads to registered endpoints. Signing is Stripe-style:
//! `X-Webhook-Timestamp` (unix seconds) plus
//! `X-Webhook-Signature: v1=<hex hmac_sha256(payload, secret)>` —
//! merchants verify with `webhookkit::verify_hmac_sha256` from the
//! same estate kit. Failures back off 1m/5m/30m/2h/6h and go terminal
//! after five attempts (repo-side).

use std::time::Duration;

use sqlx::PgPool;

use ecom_db::repositories::merchant_webhook_repo::MerchantWebhookRepo;

/// Backoff between attempts, indexed by (attempts - 1) after the first
/// failure: 1m, 5m, 30m, 2h, then 6h (terminal at >= 5).
const BACKOFF_SECS: [u64; 5] = [60, 300, 1800, 7200, 21600];

/// Configuration for the dispatcher.
#[derive(Debug, Clone)]
pub struct WebhookDispatcherConfig {
    /// Poll interval (seconds). Default: 15.
    pub interval_secs: u64,
    /// Max deliveries attempted per cycle. Default: 25.
    pub batch_size: i64,
    /// Per-request timeout. Default: 10s.
    pub request_timeout: Duration,
}

impl Default for WebhookDispatcherConfig {
    fn default() -> Self {
        Self {
            interval_secs: 15,
            batch_size: 25,
            request_timeout: Duration::from_secs(10),
        }
    }
}

/// The dispatcher worker.
#[derive(Clone)]
pub struct WebhookDispatcher {
    pool: PgPool,
    config: WebhookDispatcherConfig,
    client: reqwest::Client,
}

impl WebhookDispatcher {
    /// Create a new dispatcher.
    pub fn new(pool: PgPool, config: WebhookDispatcherConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(config.request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            pool,
            config,
            client,
        }
    }

    /// Run the dispatch loop forever.
    pub async fn run(&self) {
        loop {
            if let Err(e) = self.dispatch_cycle().await {
                tracing::error!(error = %e, "webhook dispatch cycle failed");
            }
            tokio::time::sleep(Duration::from_secs(self.config.interval_secs.max(1))).await;
        }
    }

    /// One dispatch cycle.
    ///
    /// # Errors
    ///
    /// Propagates store errors; per-delivery failures are recorded and
    /// retried with backoff, not fatal.
    pub async fn dispatch_cycle(&self) -> anyhow::Result<()> {
        let repo = MerchantWebhookRepo::new(self.pool.clone());
        let due = repo.claim_due(i64::from(self.config.batch_size)).await?;
        for delivery in due {
            let Some(endpoint) = repo
                .enabled_for_event(&delivery.event_type)
                .await?
                .into_iter()
                .find(|e| e.id == delivery.endpoint_id)
            else {
                // Endpoint disabled/deleted since enqueue: drop the delivery.
                repo.record_failure(delivery.id, None, "endpoint disabled or deleted")
                    .await?;
                continue;
            };

            let body = serde_json::to_vec(&serde_json::json!({
                "id": delivery.id,
                "type": delivery.event_type,
                "created_at": delivery.created_at,
                "data": delivery.payload,
            }))?;
            let timestamp = chrono::Utc::now().timestamp();
            let signature = webhookkit::sign_payload(&body, endpoint.secret.as_bytes());

            let result = self
                .client
                .post(&endpoint.url)
                .header("Content-Type", "application/json")
                .header("X-Webhook-Id", delivery.id.to_string())
                .header("X-Webhook-Timestamp", timestamp.to_string())
                .header("X-Webhook-Signature", format!("v1={signature}"))
                .body(body)
                .send()
                .await;

            match result {
                Ok(resp) if resp.status().is_success() => {
                    let code = i32::from(resp.status().as_u16());
                    repo.mark_delivered(delivery.id, code).await?;
                }
                Ok(resp) => {
                    let code = i32::from(resp.status().as_u16());
                    repo.record_failure(
                        delivery.id,
                        Some(code),
                        &format!("non-success status {code}"),
                    )
                    .await?;
                    tracing::warn!(
                        delivery = %delivery.id,
                        endpoint = %endpoint.url,
                        status = code,
                        attempt = delivery.attempts,
                        "webhook delivery failed (non-success)"
                    );
                }
                Err(e) => {
                    repo.record_failure(delivery.id, None, &e.to_string())
                        .await?;
                    tracing::warn!(
                        delivery = %delivery.id,
                        endpoint = %endpoint.url,
                        error = %e,
                        attempt = delivery.attempts,
                        "webhook delivery failed (transport)"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Backoff delay for an attempt number (1-based, post-failure).
#[must_use]
pub fn backoff_secs(attempt: i32) -> u64 {
    let idx = (attempt - 1).clamp(0, BACKOFF_SECS.len() as i32 - 1) as usize;
    BACKOFF_SECS[idx]
}
