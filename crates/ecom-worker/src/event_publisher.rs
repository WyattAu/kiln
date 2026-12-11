//! Domain-event outbox publisher.
//!
//! The relay half of the outbox pattern: state changes wrote their
//! events into `domain_events` transactionally
//! ([`ecom_db::repositories::event_outbox_repo::EventOutboxRepo::insert_within_tx`]);
//! this worker relays pending rows to the realtime hub (which fans out
//! in-process and, when a bridge is installed, to every replica via
//! Redis Streams) and marks them published.
//!
//! Semantics: at-least-once — a crash after `hub.publish` but before
//! `mark_published` re-relays on restart. Hub subscribers are broadcast
//! UIs (kitchen boards, order tracking) which tolerate replays by
//! construction; durable side effects belong to the DB state machines,
//! never to this worker.

use std::time::Duration;

use ecom_db::repositories::event_outbox_repo::EventOutboxRepo;
use ecom_realtime::Hub;
use sqlx::postgres::PgPool;

/// Maximum event payload accepted by the realtime relay.
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 32 * 1024;

/// Publisher configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Poll interval.
    pub interval_secs: u64,
    /// Maximum events relayed per cycle.
    pub batch_size: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval_secs: 2,
            batch_size: 50,
        }
    }
}

/// Outbox → hub relay worker.
#[derive(Debug, Clone)]
pub struct EventPublisher {
    repo: EventOutboxRepo,
    hub: Hub,
    config: Config,
}

impl EventPublisher {
    /// Create the publisher.
    #[must_use]
    pub const fn new(pool: PgPool, hub: Hub, config: Config) -> Self {
        Self {
            repo: EventOutboxRepo::new(pool),
            hub,
            config,
        }
    }

    /// Run the publish loop until the task is dropped.
    ///
    /// # Errors
    ///
    /// Never returns `Err` — cycle failures are logged and retried on
    /// the next tick (the outbox IS the retry state).
    pub async fn run(&self) -> anyhow::Result<()> {
        let mut interval =
            tokio::time::interval(Duration::from_secs(self.config.interval_secs.max(1)));
        loop {
            interval.tick().await;
            if let Err(error) = self.run_cycle().await {
                tracing::warn!(%error, "event publisher cycle failed — will retry");
            }
        }
    }

    /// One relay cycle (also invoked directly by tests).
    ///
    /// # Errors
    ///
    /// Propagates DB errors; hub delivery is best-effort by design.
    pub async fn run_cycle(&self) -> Result<(), sqlx::Error> {
        let pending = self.repo.fetch_unpublished(self.config.batch_size).await?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut ids = Vec::with_capacity(pending.len());
        for event in &pending {
            if serde_json::to_vec(&event.payload)
                .is_ok_and(|bytes| bytes.len() <= MAX_EVENT_PAYLOAD_BYTES)
            {
                self.hub
                    .publish(&event.topic, &event.kind, event.payload.clone())
                    .await;
            } else {
                tracing::warn!(
                    event_id = %event.id,
                    max_bytes = MAX_EVENT_PAYLOAD_BYTES,
                    "oversized domain event skipped by realtime relay"
                );
            }
            // Always advance the outbox marker: a malformed or oversized
            // live-only payload must not pin the head of the durable queue.
            ids.push(event.id);
        }
        self.repo.mark_published(&ids).await?;
        tracing::debug!(count = pending.len(), "domain events relayed to hub");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_are_sane() {
        const {
            assert!(MAX_EVENT_PAYLOAD_BYTES > 0);
        }
        let c = Config::default();
        assert!(c.interval_secs >= 1);
        assert!(c.batch_size > 0 && c.batch_size <= 500);
    }
}
