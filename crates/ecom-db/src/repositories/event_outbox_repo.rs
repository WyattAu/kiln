//! Domain-event outbox repository.
//!
//! The transactional outbox half of the event backbone: state changes
//! write their events into `domain_events` **in the same transaction**,
//! and the [`crate::repositories::event_outbox_repo`] publisher worker
//! relays them to the realtime hub afterwards. See migration
//! `1790000019_domain_events.sql`.

use sqlx::postgres::{PgConnection, PgPool};
use uuid::Uuid;

/// A stored domain event row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct DomainEventRow {
    /// Event id (UUID v7 — time-ordered).
    pub id: Uuid,
    /// Topic string (e.g. `order:{id}`).
    pub topic: String,
    /// Kind discriminator (e.g. `order.paid`).
    pub kind: String,
    /// JSON payload.
    pub payload: serde_json::Value,
    /// Row creation time.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Set when the publisher relayed the event; `NULL` = pending.
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Outbox read/write access.
#[derive(Debug, Clone)]
pub struct EventOutboxRepo {
    pool: PgPool,
}

impl EventOutboxRepo {
    /// Create a repo handle from the shared pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Record an event **inside the caller's transaction** — this is
    /// the correctness core of the outbox pattern: event and state
    /// change commit or roll back together.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error` on write failure (the caller's
    /// transaction should roll back).
    pub async fn insert_within_tx(
        conn: &mut PgConnection,
        id: Uuid,
        topic: &str,
        kind: &str,
        payload: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO domain_events (id, topic, kind, payload) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(topic)
        .bind(kind)
        .bind(payload)
        .execute(&mut *conn)
        .await
        .map(|_| ())
    }

    /// Fetch up to `limit` pending events, oldest first.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn fetch_unpublished(&self, limit: i64) -> Result<Vec<DomainEventRow>, sqlx::Error> {
        sqlx::query_as::<_, DomainEventRow>(
            "SELECT id, topic, kind, payload, created_at, published_at \
             FROM domain_events \
             WHERE published_at IS NULL \
             ORDER BY created_at ASC \
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark events as published (at-least-once marker).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_published(&self, ids: &[Uuid]) -> Result<u64, sqlx::Error> {
        if ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query("UPDATE domain_events SET published_at = now() WHERE id = ANY($1)")
            .bind(ids)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }
}
