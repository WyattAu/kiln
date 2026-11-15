//! App marketplace repository (G-PLATFORM-01).
//!
//! Apps authenticate with client_id + client_secret and receive opaque
//! bearer tokens (SHA-256 hashed, 1h TTL) carrying scopes for the
//! public integration API. Secrets and tokens are never stored raw.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct MarketplaceAppRow {
    pub id: Uuid,
    pub name: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

pub struct MarketplaceRepo {
    pool: PgPool,
}

impl MarketplaceRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Validate client credentials; returns (app_id, scopes) when active.
    pub async fn verify_credentials(
        &self,
        client_id: &str,
        client_secret_hash: &str,
    ) -> Result<Option<(Uuid, Vec<String>)>, sqlx::Error> {
        let row: Option<(Uuid, Vec<String>)> = sqlx::query_as(
            r"SELECT id, scopes FROM marketplace_apps
                WHERE client_id = $1
                  AND client_secret_hash = $2
                  AND is_active",
        )
        .bind(client_id)
        .bind(client_secret_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Insert an app token (hash only).
    pub async fn insert_token(
        &self,
        app_id: Uuid,
        token_hash: &str,
        scopes: &[String],
        expires_at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO marketplace_tokens (app_id, token_hash, scopes, expires_at)
                   VALUES ($1, $2, $3, $4)",
        )
        .bind(app_id)
        .bind(token_hash)
        .bind(scopes)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Resolve a bearer token to its scopes (unexpired only).
    pub async fn token_scopes(
        &self,
        token_hash: &str,
    ) -> Result<Option<Vec<String>>, sqlx::Error> {
        let row: Option<(Vec<String>,)> = sqlx::query_as(
            r"SELECT scopes FROM marketplace_tokens
                WHERE token_hash = $1 AND expires_at > now()",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(s,)| s))
    }

    /// Revoke all tokens for an app (secret rotation side effect).
    pub async fn revoke_tokens(&self, app_id: Uuid) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM marketplace_tokens WHERE app_id = $1")
            .bind(app_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    // ── Admin CRUD ──────────────────────────────────────

    /// Public directory: active apps, public fields only.
    pub async fn list_directory(&self) -> Result<Vec<MarketplaceAppRow>, sqlx::Error> {
        sqlx::query_as::<_, MarketplaceAppRow>(
            r"SELECT id, name, client_id, scopes, is_active, created_at
                 FROM marketplace_apps WHERE is_active = true
                 ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn list_apps(&self) -> Result<Vec<MarketplaceAppRow>, sqlx::Error> {
        sqlx::query_as::<_, MarketplaceAppRow>(
            r"SELECT id, name, client_id, scopes, is_active, created_at
                 FROM marketplace_apps ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    pub async fn create_app(
        &self,
        name: &str,
        client_id: &str,
        client_secret_hash: &str,
        scopes: &[String],
    ) -> Result<MarketplaceAppRow, sqlx::Error> {
        sqlx::query_as::<_, MarketplaceAppRow>(
            r#"INSERT INTO marketplace_apps (name, client_id, client_secret_hash, scopes)
                    VALUES ($1, $2, $3, $4)
               RETURNING id, name, client_id, scopes, is_active, created_at"#,
        )
        .bind(name)
        .bind(client_id)
        .bind(client_secret_hash)
        .bind(scopes)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn rotate_secret(
        &self,
        id: Uuid,
        new_hash: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE marketplace_apps
                    SET client_secret_hash = $2
                    WHERE id = $1",
        )
        .bind(id)
        .bind(new_hash)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() > 0 {
            self.revoke_tokens(id).await?;
        }
        Ok(result.rows_affected() > 0)
    }

    pub async fn delete_app(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM marketplace_apps WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}
