use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeoInternalLinkRow {
    pub id: Uuid,
    pub source_type: String,
    pub source_slug: String,
    pub target_type: String,
    pub target_slug: String,
    pub anchor_text: String,
    pub position: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSeoInternalLink {
    pub source_type: String,
    pub source_slug: String,
    pub target_type: String,
    pub target_slug: String,
    pub anchor_text: String,
    pub position: Option<String>,
}

const COLUMNS: &str = "id, source_type, source_slug, target_type, target_slug, anchor_text, position, is_active, created_at";

#[derive(Clone)]
pub struct SeoInternalLinkRepo {
    pool: PgPool,
}

impl SeoInternalLinkRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get_for_source(
        &self,
        source_type: &str,
        source_slug: &str,
    ) -> Result<Vec<SeoInternalLinkRow>, sqlx::Error> {
        sqlx::query_as::<_, SeoInternalLinkRow>(&format!(
            "SELECT {COLUMNS} FROM seo_internal_links WHERE source_type = $1 AND source_slug = $2 AND is_active = true ORDER BY created_at ASC"
        ))
        .bind(source_type)
        .bind(source_slug)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SeoInternalLinkRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, SeoInternalLinkRow>(&format!(
            "SELECT {COLUMNS} FROM seo_internal_links ORDER BY created_at DESC LIMIT $1 OFFSET $2"
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM seo_internal_links")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    pub async fn insert(
        &self,
        input: &CreateSeoInternalLink,
    ) -> Result<SeoInternalLinkRow, sqlx::Error> {
        sqlx::query_as::<_, SeoInternalLinkRow>(&format!(
            "INSERT INTO seo_internal_links (source_type, source_slug, target_type, target_slug, anchor_text, position) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (source_type, source_slug, target_type, target_slug) WHERE is_active = true DO UPDATE SET anchor_text = $5, position = $6 RETURNING {COLUMNS}"
        ))
        .bind(&input.source_type)
        .bind(&input.source_slug)
        .bind(&input.target_type)
        .bind(&input.target_slug)
        .bind(&input.anchor_text)
        .bind(input.position.as_deref().unwrap_or("inline"))
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM seo_internal_links WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
