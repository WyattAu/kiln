use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `seo_redirects` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeoRedirectRow {
    pub id: Uuid,
    pub source_path: String,
    pub target_path: String,
    pub status_code: i32,
    pub is_active: bool,
    pub hit_count: i64,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSeoRedirect {
    pub source_path: String,
    pub target_path: String,
    pub status_code: Option<i32>,
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSeoRedirect {
    pub target_path: Option<String>,
    pub status_code: Option<i32>,
    pub is_active: Option<bool>,
    pub notes: Option<String>,
}

const COLUMNS: &str = "id, source_path, target_path, status_code, is_active, hit_count, notes, created_at, updated_at";

#[derive(Clone)]
pub struct SeoRedirectRepo {
    pool: PgPool,
}

impl SeoRedirectRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Look up a redirect by source path. Increments `hit_count` as a side effect.
    pub async fn lookup(&self, source_path: &str) -> Result<Option<SeoRedirectRow>, sqlx::Error> {
        sqlx::query_as::<_, SeoRedirectRow>(&format!(
            "UPDATE seo_redirects SET hit_count = hit_count + 1, updated_at = now() WHERE source_path = $1 AND is_active = true RETURNING {COLUMNS}"
        ))
        .bind(source_path)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SeoRedirectRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, SeoRedirectRow>(&format!(
            "SELECT {COLUMNS} FROM seo_redirects ORDER BY created_at DESC LIMIT $1 OFFSET $2"
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM seo_redirects")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    /// Public feed of active redirects (source/target/status only —
    /// no notes). Consumed by storefront builds to generate host-level
    /// `_redirects` files.
    pub async fn list_active_public(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<SeoRedirectRow>, sqlx::Error> {
        sqlx::query_as::<_, SeoRedirectRow>(&format!(
            "SELECT {COLUMNS} FROM seo_redirects
              WHERE is_active = true
              ORDER BY created_at DESC LIMIT $1 OFFSET $2"
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn insert(&self, input: &CreateSeoRedirect) -> Result<SeoRedirectRow, sqlx::Error> {
        sqlx::query_as::<_, SeoRedirectRow>(&format!(
            "INSERT INTO seo_redirects (source_path, target_path, status_code, notes) VALUES ($1, $2, $3, $4) RETURNING {COLUMNS}"
        ))
        .bind(&input.source_path)
        .bind(&input.target_path)
        .bind(input.status_code.unwrap_or(301))
        .bind(&input.notes)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update(
        &self,
        id: Uuid,
        input: &UpdateSeoRedirect,
    ) -> Result<SeoRedirectRow, sqlx::Error> {
        sqlx::query_as::<_, SeoRedirectRow>(&format!(
            "UPDATE seo_redirects SET target_path = COALESCE($2, target_path), status_code = COALESCE($3, status_code), is_active = COALESCE($4, is_active), notes = COALESCE($5, notes), updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
        ))
        .bind(id)
        .bind(&input.target_path)
        .bind(input.status_code)
        .bind(input.is_active)
        .bind(&input.notes)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM seo_redirects WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn bulk_insert(&self, redirects: &[CreateSeoRedirect]) -> Result<u64, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let mut count = 0u64;
        for r in redirects {
            sqlx::query(
                "INSERT INTO seo_redirects (source_path, target_path, status_code, notes) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            )
            .bind(&r.source_path)
            .bind(&r.target_path)
            .bind(r.status_code.unwrap_or(301))
            .bind(&r.notes)
            .execute(&mut *tx)
            .await?;
            count += 1;
        }
        tx.commit().await?;
        Ok(count)
    }
}
