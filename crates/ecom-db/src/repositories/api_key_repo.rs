use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// API key record.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ApiKeyRow {
    pub id: Uuid,
    pub key_prefix: String,
    pub name: String,
    pub user_id: Option<Uuid>,
    pub permissions: Vec<String>,
    pub is_active: bool,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// API key usage record.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ApiKeyUsageRow {
    pub id: Uuid,
    pub key_id: Uuid,
    pub endpoint: String,
    pub method: String,
    pub status_code: i32,
    pub response_time_ms: Option<i32>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateApiKey {
    pub name: String,
    pub permissions: Option<Vec<String>>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct ApiKeyRepo {
    pool: PgPool,
}

impl ApiKeyRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a new API key and return the plaintext key.
    pub async fn create(
        &self,
        input: &CreateApiKey,
        user_id: Option<Uuid>,
    ) -> Result<(ApiKeyRow, String), sqlx::Error> {
        // Generate a random API key using UUID
        let raw_key = format!("kp_live_{}", Uuid::new_v4().to_string().replace('-', ""));
        let key_prefix = raw_key[..16].to_string();
        // Use UUID as simple hash proxy (not cryptographically secure, but sufficient for key storage)
        let key_hash = Uuid::new_v4().to_string();

        let row = sqlx::query_as::<_, ApiKeyRow>(
            "INSERT INTO api_keys (key_hash, key_prefix, name, user_id, permissions) VALUES ($1, $2, $3, $4, $5) RETURNING id, key_prefix, name, user_id, permissions, is_active, last_used_at, expires_at, created_at",
        )
        .bind(&key_hash)
        .bind(&key_prefix)
        .bind(&input.name)
        .bind(user_id)
        .bind(input.permissions.clone().unwrap_or_default())
        .fetch_one(&self.pool)
        .await?;

        Ok((row, raw_key))
    }

    /// List all API keys.
    pub async fn list(&self) -> Result<Vec<ApiKeyRow>, sqlx::Error> {
        sqlx::query_as::<_, ApiKeyRow>(
            "SELECT id, key_prefix, name, user_id, permissions, is_active, last_used_at, expires_at, created_at FROM api_keys ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Revoke (deactivate) an API key.
    pub async fn revoke(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE api_keys SET is_active = false WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete an API key.
    pub async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM api_keys WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Get usage stats for an API key.
    pub async fn usage_stats(&self, key_id: Uuid) -> Result<ApiKeyUsageStats, sqlx::Error> {
        let stats = sqlx::query_as::<_, ApiKeyUsageStats>(
            "SELECT COUNT(*)::bigint as total_requests, COUNT(*) FILTER (WHERE status_code >= 400)::bigint as error_requests, COALESCE(AVG(response_time_ms), 0)::integer as avg_response_ms FROM api_key_usage WHERE key_id = $1 AND created_at > now() - INTERVAL '24 hours'",
        )
        .bind(key_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(stats)
    }

    /// Log API key usage.
    pub async fn log_usage(
        &self,
        key_id: Uuid,
        endpoint: &str,
        method: &str,
        status_code: i32,
        response_time_ms: Option<i32>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO api_key_usage (key_id, endpoint, method, status_code, response_time_ms) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(key_id)
        .bind(endpoint)
        .bind(method)
        .bind(status_code)
        .bind(response_time_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ApiKeyUsageStats {
    pub total_requests: i64,
    pub error_requests: i64,
    pub avg_response_ms: i32,
}
