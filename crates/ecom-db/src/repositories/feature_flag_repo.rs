//! Repository for the `feature_overrides` table.
//!
//! Stores runtime feature-flag overrides that are managed via the admin
//! panel. When a feature is not present in this table, the compiled
//! default from `FeatureFlags` is used.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `feature_overrides` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FeatureOverrideRow {
    pub id: Uuid,
    pub feature_key: String,
    pub is_enabled: bool,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// Repository for feature-flag override database operations.
#[derive(Clone)]
pub struct FeatureFlagRepo {
    pool: PgPool,
}

impl FeatureFlagRepo {
    /// Create a new feature-flag repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Fetch all overrides.
    pub async fn list_all(&self) -> Result<Vec<FeatureOverrideRow>, sqlx::Error> {
        sqlx::query_as::<_, FeatureOverrideRow>(
            r"SELECT id, feature_key, is_enabled, updated_by, updated_at
               FROM feature_overrides
               ORDER BY feature_key",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Fetch a single override by feature key.
    pub async fn find_by_key(
        &self,
        feature_key: &str,
    ) -> Result<Option<FeatureOverrideRow>, sqlx::Error> {
        sqlx::query_as::<_, FeatureOverrideRow>(
            r"SELECT id, feature_key, is_enabled, updated_by, updated_at
               FROM feature_overrides WHERE feature_key = $1",
        )
        .bind(feature_key)
        .fetch_optional(&self.pool)
        .await
    }

    /// Upsert an override. Creates or updates in a single statement.
    pub async fn upsert(
        &self,
        feature_key: &str,
        is_enabled: bool,
        updated_by: Uuid,
    ) -> Result<FeatureOverrideRow, sqlx::Error> {
        sqlx::query_as::<_, FeatureOverrideRow>(
            r"INSERT INTO feature_overrides (feature_key, is_enabled, updated_by)
               VALUES ($1, $2, $3)
               ON CONFLICT (feature_key)
               DO UPDATE SET is_enabled = $2, updated_by = $3, updated_at = NOW()
               RETURNING id, feature_key, is_enabled, updated_by, updated_at",
        )
        .bind(feature_key)
        .bind(is_enabled)
        .bind(updated_by)
        .fetch_one(&self.pool)
        .await
    }

    /// Delete an override (revert to compiled default).
    /// Returns `true` if a row was deleted.
    pub async fn delete(&self, feature_key: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM feature_overrides WHERE feature_key = $1")
            .bind(feature_key)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_override_row_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FeatureOverrideRow>();
    }
}
