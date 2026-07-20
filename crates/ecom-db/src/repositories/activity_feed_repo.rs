use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Activity feed entry for change tracking.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ActivityFeedRow {
    pub id: Uuid,
    pub user_id: Option<Uuid>,
    pub user_name: String,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<Uuid>,
    pub entity_name: Option<String>,
    pub changes: Option<serde_json::Value>,
    pub ip_address: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateActivityEntry {
    pub user_id: Option<Uuid>,
    pub user_name: String,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<Uuid>,
    pub entity_name: Option<String>,
    pub changes: Option<serde_json::Value>,
    pub ip_address: Option<String>,
}

#[derive(Clone)]
pub struct ActivityFeedRepo {
    pool: PgPool,
}

impl ActivityFeedRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Log an activity entry.
    pub async fn log(&self, input: &CreateActivityEntry) -> Result<ActivityFeedRow, sqlx::Error> {
        sqlx::query_as::<_, ActivityFeedRow>(
            "INSERT INTO activity_feed (user_id, user_name, action, entity_type, entity_id, entity_name, changes, ip_address) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id, user_id, user_name, action, entity_type, entity_id, entity_name, changes, ip_address, created_at",
        )
        .bind(input.user_id)
        .bind(&input.user_name)
        .bind(&input.action)
        .bind(&input.entity_type)
        .bind(input.entity_id)
        .bind(&input.entity_name)
        .bind(&input.changes)
        .bind(&input.ip_address)
        .fetch_one(&self.pool)
        .await
    }

    /// List activity feed entries, newest first.
    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<ActivityFeedRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, ActivityFeedRow>(
            "SELECT id, user_id, user_name, action, entity_type, entity_id, entity_name, changes, ip_address, created_at FROM activity_feed ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM activity_feed")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    /// List activity for a specific entity.
    pub async fn list_for_entity(
        &self,
        entity_type: &str,
        entity_id: Uuid,
        limit: i64,
    ) -> Result<Vec<ActivityFeedRow>, sqlx::Error> {
        sqlx::query_as::<_, ActivityFeedRow>(
            "SELECT id, user_id, user_name, action, entity_type, entity_id, entity_name, changes, ip_address, created_at FROM activity_feed WHERE entity_type = $1 AND entity_id = $2 ORDER BY created_at DESC LIMIT $3",
        )
        .bind(entity_type)
        .bind(entity_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Get recent activity (for live feed).
    pub async fn recent(&self, since: DateTime<Utc>) -> Result<Vec<ActivityFeedRow>, sqlx::Error> {
        sqlx::query_as::<_, ActivityFeedRow>(
            "SELECT id, user_id, user_name, action, entity_type, entity_id, entity_name, changes, ip_address, created_at FROM activity_feed WHERE created_at > $1 ORDER BY created_at DESC LIMIT 50",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await
    }
}
