use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `audit_logs` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AuditRow {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<String>,
    pub changes: Option<serde_json::Value>,
    pub ip_address: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Repository for the `audit_logs` table.
#[derive(Clone)]
pub struct AuditRepo {
    pool: PgPool,
}

impl AuditRepo {
    /// Create a new audit log repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List audit log entries, newest first, paginated by `LIMIT`/`OFFSET`.
    /// Optional `entity_type` and `entity_id` filters narrow results to a
    /// specific entity (e.g. one batch's audit trail).
    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
        entity_type: Option<&str>,
        entity_id: Option<&str>,
    ) -> Result<Vec<AuditRow>, sqlx::Error> {
        sqlx::query_as::<_, AuditRow>(
            "SELECT id, user_id, action, entity_type, entity_id::text, changes, ip_address::text, created_at FROM audit_logs WHERE ($3::text IS NULL OR entity_type = $3) AND ($4::text IS NULL OR entity_id::text = $4) ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(entity_type)
        .bind(entity_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Insert an audit log entry. `entity_id` is stored as a UUID (the `::text`
    /// cast in read queries normalises it to a string for display).
    ///
    /// `ip_address` is omitted — the route handler layer doesn't currently
    /// extract client IPs; the column defaults to NULL.
    pub async fn insert(
        &self,
        user_id: Option<Uuid>,
        action: &str,
        entity_type: &str,
        entity_id: Option<Uuid>,
        changes: Option<&serde_json::Value>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO audit_logs (user_id, action, entity_type, entity_id, changes) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(user_id)
        .bind(action)
        .bind(entity_type)
        .bind(entity_id)
        .bind(changes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ── Worker methods (called by data_retention) ────────────────────

    /// Delete audit log entries older than 5 years. Returns the count deleted.
    pub async fn delete_older_than_5_years(&self) -> Result<u64, sqlx::Error> {
        let result =
            sqlx::query("DELETE FROM audit_logs WHERE created_at < now() - INTERVAL '5 years'")
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected())
    }
}
