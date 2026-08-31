//! Push-notification port (FCM / APNs seam).
//!
//! The mobile app is a first-class frontend of this platform; push is
//! the transport users actually see. This crate defines the port only —
//! adapters live behind features when credentials are wired:
//!
//! - `fcm` (planned): Firebase Cloud Messaging v1, service-account
//!   `OAuth2`, `https://fcm.googleapis.com/v1/projects/{id}/messages:send`;
//! - `apns` (planned): token-based JWT auth (`.p8` key), APNs host
//!   per environment.
//!
//! Until an adapter ships, [`LogPushAdapter`] provides the same
//! observability as email without external effects, and the
//! notification service can be built against the port now.

use std::collections::HashMap;

#[cfg(feature = "fcm")]
pub mod fcm;

/// Addressing for a push delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    /// Platform token (FCM registration id / APNs device token).
    pub token: String,
    /// Platform discriminator for adapter routing.
    pub platform: Platform,
}

/// Supported push platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    /// Android via Firebase Cloud Messaging.
    Fcm,
    /// iOS/macOS via Apple Push Notification service.
    Apns,
}

/// A push notification request.
#[derive(Debug, Clone)]
pub struct PushMessage {
    /// Short alert title.
    pub title: String,
    /// Alert body.
    pub body: String,
    /// Deep link / route to open on tap (e.g. `myapp://orders/42`).
    pub deeplink: Option<String>,
    /// Adapter-specific payload passthrough (badges, sounds, data).
    pub data: HashMap<String, String>,
}

/// Delivery outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    /// Queued/accepted by the platform service.
    Sent,
    /// The device token is permanently invalid — remove it.
    InvalidToken(String),
    /// Transient failure — retryable by the caller.
    RetryLater(String),
}

/// Outbound push port. Adapters: FCM v1, APNs (planned), log (default).
#[async_trait::async_trait]
pub trait PushPort: Send + Sync {
    /// Send `message` to `target`.
    ///
    /// # Errors
    ///
    /// Adapter-defined transport errors; use [`PushOutcome`] for
    /// platform-level results instead of `Err` for those.
    async fn send(&self, target: &PushTarget, message: &PushMessage)
    -> anyhow::Result<PushOutcome>;
}

/// No-op adapter: logs deliveries, always succeeds. The default until a
/// real adapter is wired — keeps notification flows observable.
#[derive(Debug, Default, Clone, Copy)]
pub struct LogPushAdapter;

#[async_trait::async_trait]
impl PushPort for LogPushAdapter {
    async fn send(
        &self,
        target: &PushTarget,
        message: &PushMessage,
    ) -> anyhow::Result<PushOutcome> {
        tracing::info!(
            platform = ?target.platform,
            title = %message.title,
            "push notification (log adapter — no real delivery configured)"
        );
        Ok(PushOutcome::Sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn log_adapter_reports_sent() {
        let port = LogPushAdapter;
        let outcome = port
            .send(
                &PushTarget {
                    token: "tok".into(),
                    platform: Platform::Fcm,
                },
                &PushMessage {
                    title: "Order update".into(),
                    body: "Your order is on the way".into(),
                    deeplink: Some("app://orders/42".into()),
                    data: HashMap::new(),
                },
            )
            .await
            .expect("log adapter never fails");
        assert_eq!(outcome, PushOutcome::Sent);
    }
}
