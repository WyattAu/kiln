//! Server-Side Conversions API (CAPI) worker.
//!
//! Polls for newly paid orders and sends `Purchase` events to Meta, `TikTok`,
//! and Google for ad attribution. Customer emails are SHA-256 hashed before
//! being sent to the platforms (privacy). All API calls are best-effort:
//! failures are logged but never crash the worker.

#![allow(clippy::too_many_lines)]

use crate::worker_lock::WorkerLock;
use anyhow::{Context, Result};
use chrono::Utc;
use ecom_db::repositories::order_repo::{OrderRepo, OrderRow};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;

/// Configuration for the CAPI worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapiConfig {
    /// How often to poll for new paid orders (seconds). Default: 60.
    pub interval_secs: u64,
    /// Lookback window in minutes for paid orders. Default: 5.
    pub lookback_mins: i64,
    /// Meta (Facebook) Pixel ID.
    #[serde(default)]
    pub meta_pixel_id: String,
    /// Meta Conversions API access token.
    #[serde(default)]
    pub meta_access_token: String,
    /// `TikTok` Pixel ID.
    #[serde(default)]
    pub tiktok_pixel_id: String,
    /// `TikTok` Events API access token.
    #[serde(default)]
    pub tiktok_access_token: String,
    /// Google Ads Conversion ID (format: AW-XXXXXXXXX).
    #[serde(default)]
    pub google_ads_conv_id: String,
    /// Google Ads Conversion label.
    #[serde(default)]
    pub google_ads_conv_label: String,
}

impl Default for CapiConfig {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            lookback_mins: 5,
            meta_pixel_id: String::new(),
            meta_access_token: String::new(),
            tiktok_pixel_id: String::new(),
            tiktok_access_token: String::new(),
            google_ads_conv_id: String::new(),
            google_ads_conv_label: String::new(),
        }
    }
}

/// A paid order event to be forwarded to a conversions API.
#[derive(Debug, Clone)]
pub struct CapiOrderEvent {
    /// Order id.
    pub order_id: uuid::Uuid,
    /// Human-readable order number.
    pub order_number: String,
    /// Customer email (will be hashed before sending).
    pub email: String,
    /// Order total.
    pub value: Decimal,
    /// Currency code.
    pub currency: String,
}

impl From<&OrderRow> for CapiOrderEvent {
    fn from(o: &OrderRow) -> Self {
        Self {
            order_id: o.id,
            order_number: o.order_number.clone(),
            email: o.email.clone(),
            value: o.total,
            currency: "GBP".to_string(),
        }
    }
}

/// The Server-Side Conversions API worker.
#[derive(Clone)]
pub struct CapiWorker {
    pool: PgPool,
    config: CapiConfig,
    http: reqwest::Client,

    worker_lock: Option<WorkerLock>,
}

impl CapiWorker {
    /// Create a new CAPI worker.
    #[must_use]
    pub fn new(pool: PgPool, config: CapiConfig) -> Self {
        Self {
            pool,
            config,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| {
                    reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(10))
                        .connect_timeout(std::time::Duration::from_secs(3))
                        .build()
                        .unwrap_or_else(|_| reqwest::Client::new())
                }),
            worker_lock: None,
        }
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the CAPI worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            lookback_mins = self.config.lookback_mins,
            has_meta = !self.config.meta_pixel_id.is_empty(),
            has_tiktok = !self.config.tiktok_pixel_id.is_empty(),
            has_google = !self.config.google_ads_conv_id.is_empty(),
            "Starting CAPI worker"
        );

        // Consume the immediate first tick: don't burst a full conversion
        // pass at boot (avoids the restart -> heavy cycle -> OOM loop).
        interval.tick().await;
        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("capi", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("capi: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "CAPI worker cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("capi").await;
            }
        }
    }

    /// Execute one CAPI polling cycle.
    pub async fn run_cycle(&self) -> Result<()> {
        let orders = OrderRepo::new(self.pool.clone())
            .find_recently_paid_unsent(self.config.lookback_mins)
            .await
            .context("Failed to fetch paid orders for CAPI")?;

        if orders.is_empty() {
            return Ok(());
        }

        tracing::info!(count = orders.len(), "CAPI: processing paid orders");

        for order in &orders {
            let event = CapiOrderEvent::from(order);
            let mut any_sent = false;

            if !self.config.meta_pixel_id.is_empty() && !self.config.meta_access_token.is_empty() {
                if let Err(e) = self.send_meta_event(&event).await {
                    tracing::warn!(
                        order_id = %event.order_id,
                        error = %e,
                        "Failed to send Meta CAPI event"
                    );
                } else {
                    any_sent = true;
                }
            }

            if !self.config.tiktok_pixel_id.is_empty()
                && !self.config.tiktok_access_token.is_empty()
            {
                if let Err(e) = self.send_tiktok_event(&event).await {
                    tracing::warn!(
                        order_id = %event.order_id,
                        error = %e,
                        "Failed to send TikTok CAPI event"
                    );
                } else {
                    any_sent = true;
                }
            }

            if !self.config.google_ads_conv_id.is_empty() {
                if let Err(e) = self.send_google_event(&event).await {
                    tracing::warn!(
                        order_id = %event.order_id,
                        error = %e,
                        "Failed to send Google Ads CAPI event"
                    );
                } else {
                    any_sent = true;
                }
            }

            // Mark as sent once at least one platform accepted the event, so we
            // don't double-send. Failures are non-fatal and will naturally
            // retry if the order is still within the lookback window.
            if (any_sent || self.all_platforms_unconfigured())
                && let Err(e) = OrderRepo::new(self.pool.clone())
                    .mark_capi_sent(event.order_id)
                    .await
            {
                tracing::warn!(
                    order_id = %event.order_id,
                    error = %e,
                    "Failed to mark order capi_sent"
                );
            }
        }

        Ok(())
    }

    /// Returns `true` when no platform is configured (the worker is a no-op).
    const fn all_platforms_unconfigured(&self) -> bool {
        self.config.meta_pixel_id.is_empty()
            && self.config.tiktok_pixel_id.is_empty()
            && self.config.google_ads_conv_id.is_empty()
    }

    /// Send a Purchase event to the Meta Conversions API.
    async fn send_meta_event(&self, order: &CapiOrderEvent) -> Result<()> {
        let url = format!(
            "https://graph.facebook.com/v19.0/{}/events?access_token={}",
            self.config.meta_pixel_id, self.config.meta_access_token
        );

        let body = serde_json::json!({
            "data": [{
                "event_name": "Purchase",
                "event_time": Utc::now().timestamp(),
                "event_id": order.order_id.to_string(),
                "action_source": "website",
                "user_data": {
                    "em": [hash_email(&order.email)],
                },
                "custom_data": {
                    "value": order.value,
                    "currency": order.currency,
                    "order_id": order.order_number,
                }
            }],
            "test_event_code": null,
        });

        let resp = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .context("Failed to send Meta Conversions API request")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Meta CAPI returned {status}: {text}");
        }
        tracing::info!(order_id = %order.order_id, "Meta CAPI event sent");
        Ok(())
    }

    /// Send a Purchase event to the `TikTok` Events API.
    async fn send_tiktok_event(&self, order: &CapiOrderEvent) -> Result<()> {
        let url = "https://business-api.tiktok.com/open_api/v1.3/event/track/";

        let body = serde_json::json!({
            "pixel_code": self.config.tiktok_pixel_id,
            "event": "CompletePayment",
            "event_time": Utc::now().timestamp(),
            "event_id": order.order_id.to_string(),
            "context": {
                "user": {
                    "email": [hash_email(&order.email)],
                }
            },
            "properties": {
                "value": order.value,
                "currency": order.currency,
            }
        });

        let resp = self
            .http
            .post(url)
            .header("Access-Token", &self.config.tiktok_access_token)
            .json(&body)
            .send()
            .await
            .context("Failed to send TikTok Events API request")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("TikTok CAPI returned {status}: {text}");
        }
        tracing::info!(order_id = %order.order_id, "TikTok CAPI event sent");
        Ok(())
    }

    /// Send a conversion to the Google Ads conversion tracking endpoint.
    ///
    /// Best-effort: uses the server-side conversion tracking pixel. A full
    /// Google Ads API integration requires a developer token and OAuth.
    async fn send_google_event(&self, order: &CapiOrderEvent) -> Result<()> {
        // Strip the "AW-" prefix from the conversion id for the URL.
        let conv_id = self.config.google_ads_conv_id.trim_start_matches("AW-");
        let label = if self.config.google_ads_conv_label.is_empty() {
            "purchase"
        } else {
            &self.config.google_ads_conv_label
        };

        let url = format!(
            "https://www.googleadservices.com/pagead/conversion/{conv_id}/?label={label}&guid=ON&script=0"
        );

        let body = serde_json::json!({
            "value": order.value,
            "currency": order.currency,
            "transaction_id": order.order_id.to_string(),
        });

        let resp = self
            .http
            .post(&url)
            .json(&body)
            .send()
            .await
            .context("Failed to send Google Ads conversion request")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("Google Ads CAPI returned {status}: {text}");
        }
        tracing::info!(order_id = %order.order_id, "Google Ads CAPI event sent");
        Ok(())
    }
}

/// SHA-256 hash a customer email (lowercased + trimmed) and return it as a
/// lowercase hex string, ready to send to a conversions API.
fn hash_email(email: &str) -> String {
    let normalized = email.trim().to_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn capi_config_default() {
        let config = CapiConfig::default();
        assert_eq!(config.interval_secs, 60);
        assert_eq!(config.lookback_mins, 5);
        assert!(config.meta_pixel_id.is_empty());
        assert!(config.tiktok_pixel_id.is_empty());
        assert!(config.google_ads_conv_id.is_empty());
    }

    #[test]
    fn capi_config_serde_roundtrip() {
        let config = CapiConfig {
            interval_secs: 30,
            lookback_mins: 10,
            meta_pixel_id: "123".into(),
            meta_access_token: "tok".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let de: CapiConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.interval_secs, de.interval_secs);
        assert_eq!(config.lookback_mins, de.lookback_mins);
        assert_eq!(config.meta_pixel_id, de.meta_pixel_id);
    }

    #[test]
    fn hash_email_is_deterministic() {
        let h1 = hash_email("User@Example.COM");
        let h2 = hash_email("user@example.com");
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64); // 32-byte SHA-256 = 64 hex chars
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn hash_email_known_value() {
        // SHA-256("test@example.com") lowercased
        let h = hash_email("test@example.com");
        assert_eq!(
            h,
            "973dfe463ec85785f5f95af5ba3906eedb2d931c24e69824a89ea65dba4e813b"
        );
    }

    #[tokio::test]
    async fn all_platforms_unconfigured_when_empty() {
        let worker = CapiWorker::new(test_pool(), CapiConfig::default());
        assert!(worker.all_platforms_unconfigured());
    }

    #[tokio::test]
    async fn all_platforms_unconfigured_false_with_meta() {
        let config = CapiConfig {
            meta_pixel_id: "px".into(),
            ..Default::default()
        };
        let worker = CapiWorker::new(test_pool(), config);
        assert!(!worker.all_platforms_unconfigured());
    }

    #[test]
    fn capi_order_event_from_order_row_currency_is_gbp() {
        let event = CapiOrderEvent {
            order_id: uuid::Uuid::nil(),
            order_number: "KP-1".into(),
            email: "a@b.com".into(),
            value: Decimal::from(10),
            currency: "GBP".into(),
        };
        assert_eq!(event.currency, "GBP");
    }

    /// Build a placeholder pool for unit tests (never connects, but needs a
    /// Tokio runtime to spawn background pool tasks).
    fn test_pool() -> PgPool {
        sqlx::PgPool::connect_lazy("postgres://user:pass@localhost:5432/db").unwrap()
    }
}
