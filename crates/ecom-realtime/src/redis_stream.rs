//! Redis Streams cross-replica bridge and consumer (feature `redis`).
//!
//! Topology: every replica's [`Hub`] publishes through
//! [`RedisStreamBridge`] (`XADD` to a shared stream); every replica runs
//! a [`StreamConsumer`] with its **own consumer group** reading `>` and
//! feeding events into the local hub via [`Hub::publish_local`]. One
//! group per replica — not one group for the fleet — is what turns
//! consumer-group distribution into full fan-out: each group sees every
//! message.
//!
//! Delivery semantics: at-least-once per replica (a crash between
//! `XREADGROUP` and `XACK` re-delivers on restart via the pending
//! entry list — consumers must tolerate duplicates, which broadcast
//! UIs naturally do).

use std::sync::Arc;
use std::time::Duration;

use deadpool_redis::Pool;

use crate::{Bridge, Event, Hub};

/// The shared stream key all replicas bridge into.
pub const STREAM_KEY: &str = "ecom:events";
/// Maximum serialized event payload accepted by the live bridge.
pub const MAX_EVENT_BYTES: usize = 32 * 1024;
/// Maximum retained Redis stream entries.
pub const STREAM_MAXLEN: usize = 10_000;
/// Maximum events waiting for a Redis writer.
pub const BRIDGE_QUEUE_CAPACITY: usize = 512;
/// Number of fixed Redis writer tasks.
pub const BRIDGE_WRITER_COUNT: usize = 2;

/// Bridge implementation: `XADD`s every event to the shared stream.
#[derive(Clone)]
pub struct RedisStreamBridge {
    tx: Arc<flume::Sender<Event>>,
}

impl std::fmt::Debug for RedisStreamBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisStreamBridge")
            .field("queue_capacity", &BRIDGE_QUEUE_CAPACITY)
            .finish_non_exhaustive()
    }
}

impl RedisStreamBridge {
    /// Create a bridge with a bounded queue and fixed writer tasks.
    #[must_use]
    #[allow(clippy::needless_pass_by_value)]
    pub fn new(pool: Pool) -> Self {
        let (tx, rx) = flume::bounded::<Event>(BRIDGE_QUEUE_CAPACITY);
        let rx = Arc::new(rx);
        for _ in 0..BRIDGE_WRITER_COUNT {
            let pool = pool.clone();
            let rx = rx.clone();
            tokio::spawn(async move {
                while let Ok(event) = rx.recv_async().await {
                    let mut conn = match pool.get().await {
                        Ok(conn) => conn,
                        Err(error) => {
                            tracing::warn!(%error, "redis stream bridge: pool acquire failed");
                            continue;
                        }
                    };
                    let payload = event.payload.to_string();
                    let result: Result<(), redis::RedisError> = redis::cmd("XADD")
                        .arg(STREAM_KEY)
                        .arg("MAXLEN")
                        .arg("~")
                        .arg(STREAM_MAXLEN)
                        .arg("*")
                        .arg("topic")
                        .arg(event.topic)
                        .arg("kind")
                        .arg(event.kind)
                        .arg("payload")
                        .arg(payload)
                        .arg("ts")
                        .arg(event.ts)
                        .query_async(&mut conn)
                        .await;
                    if let Err(error) = result {
                        tracing::warn!(%error, "redis stream bridge: XADD failed");
                    }
                }
            });
        }
        Self { tx: Arc::new(tx) }
    }
}

impl Bridge for RedisStreamBridge {
    fn fan_out(&self, event: Event) {
        let bytes = event.payload.to_string().len();
        if bytes > MAX_EVENT_BYTES {
            tracing::warn!(
                bytes,
                max_bytes = MAX_EVENT_BYTES,
                "realtime event dropped: payload too large"
            );
            return;
        }
        if self.tx.try_send(event).is_err() {
            tracing::warn!(
                capacity = BRIDGE_QUEUE_CAPACITY,
                "realtime event dropped: bridge queue full"
            );
        }
    }
}

/// Per-replica consumer: reads the shared stream and feeds the local hub.
#[derive(Debug, Clone)]
pub struct StreamConsumer {
    pool: Pool,
    group: String,
    consumer: String,
    batch: i64,
}

impl StreamConsumer {
    /// Create a consumer. `group` MUST be unique per replica (e.g.
    /// `ecom-hub:{hostname}:{pid}`) so every replica's group receives
    /// every event.
    #[must_use]
    pub const fn new(pool: Pool, group: String, consumer: String) -> Self {
        Self {
            pool,
            group,
            consumer,
            batch: 50,
        }
    }

    /// Run until the task is dropped: ensure group, then loop
    /// `XREADGROUP … >` → publish locally → `XACK`.
    ///
    /// # Errors
    ///
    /// Returns an error only on unrecoverable setup failure; the read
    /// loop logs transient errors and retries after a short backoff.
    pub async fn run(&self, hub: Hub) -> anyhow::Result<()> {
        let mut conn = self.pool.get().await?;
        // Idempotent group creation (BUSYGROUP = already exists).
        let created: Result<String, _> = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg(STREAM_KEY)
            .arg(&self.group)
            .arg("$")
            .arg("MKSTREAM")
            .query_async(&mut conn)
            .await;
        match created {
            Ok(_) => tracing::info!(group = %self.group, "stream consumer group created"),
            Err(e) if e.to_string().contains("BUSYGROUP") => {}
            Err(e) => return Err(e.into()),
        }
        drop(conn);

        loop {
            if let Err(error) = self.drain_once(&hub).await {
                tracing::warn!(%error, "stream consumer: drain failed — backing off");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }

    async fn drain_once(&self, hub: &Hub) -> anyhow::Result<()> {
        // Pass 1 — "0": re-deliver THIS consumer's unacked backlog
        // (crash recovery, at-least-once).
        // Pass 2 — ">": block briefly for new entries.
        for read in ["0", ">"] {
            let mut conn = self.pool.get().await?;
            #[allow(clippy::type_complexity)]
            let entries: Option<Vec<(String, Vec<(String, Vec<(String, String)>)>)>> =
                redis::cmd("XREADGROUP")
                    .arg("GROUP")
                    .arg(&self.group)
                    .arg(&self.consumer)
                    .arg("COUNT")
                    .arg(self.batch)
                    .arg("BLOCK")
                    .arg(2000)
                    .arg("STREAMS")
                    .arg(STREAM_KEY)
                    .arg(read)
                    .query_async(&mut conn)
                    .await?;
            let Some(batches) = entries else { continue };

            for (_stream, msgs) in batches {
                for (id, fields) in msgs {
                    let field = |key: &str| {
                        fields
                            .iter()
                            .find(|(k, _)| k == key)
                            .map(|(_, v)| v.as_str())
                            .unwrap_or_default()
                    };
                    let topic = field("topic");
                    let kind = field("kind");
                    let payload =
                        serde_json::from_str(field("payload")).unwrap_or(serde_json::Value::Null);
                    hub.publish_local(topic, kind, payload).await;
                    let _: Result<i64, _> = redis::cmd("XACK")
                        .arg(STREAM_KEY)
                        .arg(&self.group)
                        .arg(&id)
                        .query_async(&mut conn)
                        .await;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_limits_are_finite() {
        assert!(BRIDGE_QUEUE_CAPACITY > 0);
        assert!(BRIDGE_WRITER_COUNT > 0);
        assert!(STREAM_MAXLEN > BRIDGE_QUEUE_CAPACITY);
        assert!(MAX_EVENT_BYTES <= 64 * 1024);
    }

    async fn test_pool() -> Option<Pool> {
        let url = std::env::var("REDIS_URL").unwrap_or_default();
        if url.is_empty() {
            return None;
        }
        deadpool_redis::Config::from_url(url)
            .create_pool(Some(deadpool_redis::Runtime::Tokio1))
            .ok()
    }

    #[tokio::test]
    async fn bridge_and_consumer_roundtrip_via_stream() {
        let Some(pool) = test_pool().await else {
            eprintln!("REDIS_URL not set — skipping integration test");
            return;
        };
        let hub = Hub::new();
        hub.set_bridge(std::sync::Arc::new(RedisStreamBridge::new(pool.clone())))
            .await;
        let mut rx = hub.subscribe("order:bridge-test").await;

        // Publish through the bridge.
        hub.publish(
            "order:bridge-test",
            "order.paid",
            serde_json::json!({"n": 1}),
        )
        .await;
        // Local subscriber got it immediately.
        assert!(rx.try_recv().is_ok());

        // A consumer on ANOTHER hub (simulated second replica) sees it
        // via the stream.
        let hub2 = Hub::new();
        let mut rx2 = hub2.subscribe("order:bridge-test").await;
        let consumer = StreamConsumer::new(
            pool,
            format!("test-group:{}", uuid::Uuid::now_v7()),
            "replica-b".to_string(),
        );
        // One bounded drain instead of the infinite run loop.
        consumer.drain_once(&hub2).await.expect("drain ok");
        // The entry may need a moment after the spawned XADD; retry briefly.
        for _ in 0..20 {
            if rx2.try_recv().is_ok() {
                return;
            }
            consumer.drain_once(&hub2).await.expect("drain ok");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("second replica never received the bridged event");
    }
}
