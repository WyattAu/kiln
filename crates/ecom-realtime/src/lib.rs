//! Realtime event hub for the ecom platform.
//!
//! Broadcasts domain events (order state changes, dispatch updates,
//! device telemetry) to WebSocket/SSE subscribers in-process, with a
//! [`Bridge`] seam for cross-replica fan-out (Redis pub/sub or Streams
//! adapter — same trait).
//!
//! Design notes:
//! - **Topic-based**: subscribers bind to a topic string (`order:{id}`,
//!   `dispatch:board:{venue}`, `machine:{id}`). Topic strings are
//!   cheap; no registry required.
//! - **Bounded**: every subscription is a `tokio::sync::broadcast`
//!   channel — a slow consumer is dropped events (with a visible
//!   `Lagged` error) instead of unbounded memory growth. Clients
//!   reconcile by re-fetching current state on lag, which is the
//!   correct model for state-broadcast UIs (kitchen boards, order
//!   tracking).
//! - **At-least-zero in-process, at-least-one via bridge**: the hub
//!   guarantees no ordering, only best-effort delivery; durable
//!   semantics belong to the event outbox, not the live fan-out.
//!
//! This crate is transport-agnostic: the axum WebSocket glue lives in
//! `ecom-http` (feature `food_ops`) and calls [`Hub::subscribe`] /
//! [`Hub::publish`].

use std::collections::HashMap;
use std::sync::Arc;

#[cfg(feature = "redis")]
pub mod redis_stream;

use serde_json::Value;
use tokio::sync::{RwLock, broadcast};

/// Default per-topic channel capacity (events buffered per subscriber
/// before the slowest one starts lagging).
pub const DEFAULT_CAPACITY: usize = 256;

/// A live event broadcast to topic subscribers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Event {
    /// Topic the event was published to (repeated so a subscriber on a
    /// wildcard future API can route without closures).
    pub topic: String,
    /// Event kind discriminator (e.g. `order.paid`, `courier.moved`).
    pub kind: String,
    /// JSON payload — the current state or delta of the resource.
    pub payload: Value,
    /// Publish timestamp (Unix millis).
    pub ts: i64,
}

/// Cross-replica fan-out seam.
///
/// Implementations deliver the event to other replicas (Redis pub/sub,
/// Redis Streams, NATS…) so a subscriber connected to ANY replica sees
/// events published on ALL of them. Failure to fan out must not fail
/// the publish — the bridge logs and drops.
pub trait Bridge: Send + Sync {
    /// Deliver `event` to other replicas.
    fn fan_out(&self, event: Event);
}

/// A no-op bridge for single-replica deployments.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoBridge;

impl Bridge for NoBridge {
    fn fan_out(&self, _event: Event) {}
}

/// Topic-based broadcast hub.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<HubInner>,
}

struct HubInner {
    topics: RwLock<HashMap<String, broadcast::Sender<Event>>>,
    capacity: usize,
    bridge: RwLock<Arc<dyn Bridge>>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("capacity", &self.inner.capacity)
            .finish_non_exhaustive()
    }
}

impl Hub {
    /// Create a hub with [`DEFAULT_CAPACITY`] and no bridge.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// Create a hub with a custom per-topic capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(HubInner {
                topics: RwLock::new(HashMap::new()),
                capacity: capacity.max(1),
                bridge: RwLock::new(Arc::new(NoBridge)),
            }),
        }
    }

    /// Install (or replace) the cross-replica bridge.
    pub async fn set_bridge(&self, bridge: Arc<dyn Bridge>) {
        *self.inner.bridge.write().await = bridge;
    }

    /// Subscribe to a topic. Returns the receiving end of a bounded
    /// broadcast channel; dropping the receiver unsubscribes.
    ///
    /// # Panics
    ///
    /// Never.
    pub async fn subscribe(&self, topic: &str) -> broadcast::Receiver<Event> {
        let mut topics = self.inner.topics.write().await;
        let sender = topics
            .entry(topic.to_string())
            .or_insert_with(|| broadcast::channel(self.inner.capacity).0);
        let rx = sender.subscribe();
        drop(topics);
        rx
    }

    /// Publish an event to a topic's subscribers (in-process) and to
    /// the cross-replica bridge. Returns the in-process receiver count
    /// (best-effort observability, not a delivery guarantee).
    pub async fn publish(&self, topic: &str, kind: &str, payload: Value) -> usize {
        let event = Event {
            topic: topic.to_string(),
            kind: kind.to_string(),
            payload: payload.clone(),
            ts: chrono::Utc::now().timestamp_millis(),
        };
        let delivered = self.publish_local(topic, kind, payload).await;
        self.inner.bridge.read().await.fan_out(event);
        delivered
    }

    /// Publish to local subscribers WITHOUT invoking the bridge — used
    /// by stream consumers replaying remote events (prevents
    /// publish→bridge→consume→publish loops).
    pub async fn publish_local(&self, topic: &str, kind: &str, payload: Value) -> usize {
        let event = Event {
            topic: topic.to_string(),
            kind: kind.to_string(),
            payload,
            ts: chrono::Utc::now().timestamp_millis(),
        };

        let (delivered, receivers) = {
            let topics = self.inner.topics.read().await;
            topics.get(topic).map_or((0, 0), |sender| {
                (
                    sender.send(event.clone()).unwrap_or(0),
                    sender.receiver_count(),
                )
            })
        };
        if receivers > 0 && delivered == 0 {
            tracing::warn!(
                topic,
                receivers,
                "hub publish delivered to zero subscribers (all lagged?)"
            );
        }

        // Clean up topics whose last receiver dropped.
        if receivers == 0 {
            self.inner.topics.write().await.remove(topic);
        }
        delivered
    }

    /// Remove a topic whose last receiver dropped. Call on WS close so
    /// topics do not linger until next publish (order:{id} topics never
    /// publish again after completion).
    pub async fn unsubscribe(&self, topic: &str) {
        let should_remove = {
            let topics = self.inner.topics.read().await;
            topics
                .get(topic)
                .is_some_and(|s| s.receiver_count() == 0)
        };
        if should_remove {
            self.inner.topics.write().await.remove(topic);
        }
    }

    /// Number of live topics (metrics/observability).
    pub async fn topic_count(&self) -> usize {
        self.inner.topics.read().await.len()
    }
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn subscribers_receive_published_events() {
        let hub = Hub::new();
        let mut rx = hub.subscribe("order:42").await;
        let delivered = hub
            .publish("order:42", "order.paid", json!({"status": "paid"}))
            .await;
        assert_eq!(delivered, 1);
        let event = rx.recv().await.expect("event delivered");
        assert_eq!(event.kind, "order.paid");
        assert_eq!(event.payload["status"], "paid");
    }

    #[tokio::test]
    async fn fan_out_to_multiple_subscribers() {
        let hub = Hub::new();
        let mut a = hub.subscribe("dispatch:board:1").await;
        let mut b = hub.subscribe("dispatch:board:1").await;
        hub.publish("dispatch:board:1", "courier.moved", json!({}))
            .await;
        assert!(a.recv().await.is_ok());
        assert!(b.recv().await.is_ok());
    }

    #[tokio::test]
    async fn topics_are_isolated() {
        let hub = Hub::new();
        let mut other = hub.subscribe("order:1").await;
        hub.publish("order:2", "order.paid", json!({})).await;
        // No event on order:1 — try_recv must be empty.
        assert!(other.try_recv().is_err());
    }

    #[tokio::test]
    async fn empty_topic_publish_is_a_noop() {
        let hub = Hub::new();
        let delivered = hub.publish("nobody:home", "x", json!({})).await;
        assert_eq!(delivered, 0);
    }

    #[tokio::test]
    async fn slow_subscriber_lags_instead_of_growing_memory() {
        let hub = Hub::with_capacity(4);
        let mut slow = hub.subscribe("machine:7").await;
        let _fast = hub.subscribe("machine:7").await;
        for i in 0..10 {
            hub.publish("machine:7", "telemetry", json!({"i": i})).await;
        }
        // The slow receiver must observe Lagged, not block or OOM.
        match slow.try_recv() {
            Err(broadcast::error::TryRecvError::Lagged(n)) => assert!(n >= 6),
            other => panic!("expected Lagged, got {other:?}"),
        }
    }

    struct RecordingBridge(std::sync::Mutex<Vec<Event>>);

    impl Bridge for RecordingBridge {
        fn fan_out(&self, event: Event) {
            self.0.lock().unwrap().push(event);
        }
    }

    // Nursery `significant_drop_tightening` fires on the hub handle's
    // lifetime here; dropping it earlier (already done) is sufficient —
    // the remaining hit is a false positive on the guard's temp.
    #[allow(clippy::significant_drop_tightening)]
    #[tokio::test]
    async fn bridge_receives_every_published_event() {
        let hub = Hub::new();
        let bridge = Arc::new(RecordingBridge(std::sync::Mutex::new(Vec::new())));
        hub.set_bridge(bridge.clone()).await;
        hub.publish("order:9", "order.dispatched", json!({})).await;
        drop(hub);
        let events = bridge.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "order.dispatched");
    }

    #[tokio::test]
    async fn dropped_subscribers_clean_up_topics() {
        let hub = Hub::new();
        {
            let _rx = hub.subscribe("temp:1").await;
        }
        hub.publish("temp:1", "x", json!({})).await; // triggers cleanup
        assert_eq!(hub.topic_count().await, 0);
    }
}
