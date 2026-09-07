//! Push bridge: Postgres `LISTEN`/`NOTIFY` → in-process broadcast.
//!
//! Status-change triggers (migration `1790000121_realtime_notify`, mirrored
//! in boot patches) `pg_notify` on the `payments` and `orders` channels.
//! [`run_listener`] holds one dedicated connection, parses payloads, and
//! fans events into a process-global broadcast channel. Watchers
//! (`GET /payments/{id}/stream`, kitchen/courier boards) subscribe and
//! wake the instant a status flips; their historic poll remains as a
//! backstop for missed notifies and reconnect windows, so delivery is
//! at-least-once by construction.
use std::time::Duration;

use tokio::sync::broadcast;
use uuid::Uuid;

/// Status-change event fanned out to SSE/WS watchers.
#[derive(Clone, Debug)]
pub enum BridgeEvent {
    /// Row in `payments` changed status.
    Payment { payment_id: Uuid, status: String },
    /// Row in `orders` changed status.
    Order { order_id: Uuid, status: String },
}

/// Broadcast capacity: bursts of status flips (bulk admin updates) must
/// not evict events for slow watchers faster than the poll backstop
/// re-queries. 1024 × ~100 B ≈ 100 KB.
const CAPACITY: usize = 1024;

static BRIDGE: std::sync::OnceLock<broadcast::Sender<BridgeEvent>> = std::sync::OnceLock::new();

fn sender() -> &'static broadcast::Sender<BridgeEvent> {
    BRIDGE.get_or_init(|| broadcast::channel(CAPACITY).0)
}

/// Subscribe to status-change events. Lagged receivers are the caller's
/// responsibility — every consumer keeps its poll backstop.
#[must_use]
pub fn subscribe() -> broadcast::Receiver<BridgeEvent> {
    sender().subscribe()
}

/// Publish an event (test seam + non-DB producers). No-receiver sends
/// are silently dropped.
pub fn fanout(event: BridgeEvent) {
    let _ = sender().send(event);
}

/// Run the `LISTEN` loop forever, reconnecting with capped backoff.
/// Spawn once per process (see `AppState`); never fails boot —
/// connection loss only degrades watchers to their poll backstop.
pub async fn run_listener(database_url: String) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if let Err(e) = listen_once(&database_url).await {
            tracing::warn!(error = %e, "realtime bridge LISTEN failed — retrying");
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_mins(1));
    }
}

async fn listen_once(database_url: &str) -> anyhow::Result<()> {
    use sqlx::postgres::PgListener;
    let mut listener = PgListener::connect(database_url).await?;
    listener.listen("payments").await?;
    listener.listen("orders").await?;
    tracing::info!("realtime bridge listening on payments, orders");
    loop {
        let notification = listener.recv().await?;
        if let Some(event) = parse(notification.channel(), notification.payload()) {
            fanout(event);
        }
    }
}

/// Parse a `pg_notify` into a [`BridgeEvent`]. Unknown channels and
/// malformed payloads are dropped with a warning (a poisoned notify
/// must never break the listener loop).
fn parse(channel: &str, payload: &str) -> Option<BridgeEvent> {
    let value: serde_json::Value = serde_json::from_str(payload).ok()?;
    match channel {
        "payments" => {
            let payment_id = value.get("payment_id")?.as_str()?;
            let status = value.get("status")?.as_str()?;
            Some(BridgeEvent::Payment {
                payment_id: payment_id.parse().ok()?,
                status: status.to_string(),
            })
        }
        "orders" => {
            let order_id = value.get("order_id")?.as_str()?;
            let status = value.get("status")?.as_str()?;
            Some(BridgeEvent::Order {
                order_id: order_id.parse().ok()?,
                status: status.to_string(),
            })
        }
        _ => {
            tracing::warn!(channel, "realtime bridge ignoring unknown channel");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_payment_notify() {
        let id = Uuid::now_v7();
        let payload = serde_json::json!({"payment_id": id, "status": "paid"}).to_string();
        match parse("payments", &payload) {
            Some(BridgeEvent::Payment { payment_id, status }) => {
                assert_eq!(payment_id, id);
                assert_eq!(status, "paid");
            }
            Some(BridgeEvent::Order { .. }) | None => panic!("unexpected parse failure"),
        }
    }

    #[test]
    fn parses_order_notify() {
        let id = Uuid::now_v7();
        let payload = serde_json::json!({"order_id": id, "status": "preparing"}).to_string();
        match parse("orders", &payload) {
            Some(BridgeEvent::Order { order_id, status }) => {
                assert_eq!(order_id, id);
                assert_eq!(status, "preparing");
            }
            Some(BridgeEvent::Payment { .. }) | None => panic!("unexpected parse failure"),
        }
    }

    #[test]
    fn drops_malformed_and_unknown() {
        assert!(parse("payments", "not json").is_none());
        assert!(parse("payments", r#"{"nope":1}"#).is_none());
        assert!(parse("payments", r#"{"payment_id":"not-a-uuid","status":"paid"}"#).is_none());
        assert!(parse("unicorns", r#"{"x":1}"#).is_none());
    }

    #[tokio::test]
    async fn fanout_reaches_subscribers() {
        let mut rx = subscribe();
        let id = Uuid::now_v7();
        fanout(BridgeEvent::Payment {
            payment_id: id,
            status: "paid".to_string(),
        });
        match rx.recv().await.unwrap() {
            BridgeEvent::Payment { payment_id, status } => {
                assert_eq!(payment_id, id);
                assert_eq!(status, "paid");
            }
            BridgeEvent::Order { .. } => panic!("unexpected order event"),
        }
    }
}
