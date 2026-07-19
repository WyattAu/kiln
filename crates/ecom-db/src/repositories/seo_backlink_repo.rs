use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeoBacklinkRow {
    pub id: Uuid,
    pub source_url: String,
    pub source_domain: String,
    pub target_url: String,
    pub anchor_text: Option<String>,
    pub link_type: String,
    pub status: String,
    pub da_score: Option<i32>,
    pub first_seen: DateTime<Utc>,
    pub last_checked: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSeoBacklink {
    pub source_url: String,
    pub target_url: String,
    pub anchor_text: Option<String>,
    pub link_type: Option<String>,
    pub da_score: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSeoBacklink {
    pub status: Option<String>,
    pub anchor_text: Option<String>,
    pub da_score: Option<i32>,
    pub last_checked: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, Default)]
pub struct BacklinkFilter {
    pub status: Option<String>,
    pub source_domain: Option<String>,
    pub min_da: Option<i32>,
}

const COLUMNS: &str = "id, source_url, source_domain, target_url, anchor_text, link_type, status, da_score, first_seen, last_checked, created_at, updated_at";

#[derive(Clone)]
pub struct SeoBacklinkRepo {
    pool: PgPool,
}

impl SeoBacklinkRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    fn extract_domain(url: &str) -> String {
        url.split("://")
            .nth(1)
            .unwrap_or(url)
            .split('/')
            .next()
            .unwrap_or(url)
            .to_string()
    }

    pub async fn insert(&self, input: &CreateSeoBacklink) -> Result<SeoBacklinkRow, sqlx::Error> {
        let domain = Self::extract_domain(&input.source_url);
        sqlx::query_as::<_, SeoBacklinkRow>(&format!(
            "INSERT INTO seo_backlinks (source_url, source_domain, target_url, anchor_text, link_type, da_score) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}"
        ))
        .bind(&input.source_url)
        .bind(&domain)
        .bind(&input.target_url)
        .bind(&input.anchor_text)
        .bind(input.link_type.as_deref().unwrap_or("dofollow"))
        .bind(input.da_score)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &BacklinkFilter,
    ) -> Result<(Vec<SeoBacklinkRow>, i64), sqlx::Error> {
        let mut conditions = Vec::new();
        let mut bind_idx = 2usize;

        if filter.status.is_some() {
            bind_idx += 1;
            conditions.push(format!("status = ${bind_idx}"));
        }
        if filter.source_domain.is_some() {
            bind_idx += 1;
            conditions.push(format!("source_domain = ${bind_idx}"));
        }
        if filter.min_da.is_some() {
            bind_idx += 1;
            conditions.push(format!("da_score >= ${bind_idx}"));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let query = format!(
            "SELECT {COLUMNS} FROM seo_backlinks {where_clause} ORDER BY created_at DESC LIMIT $1 OFFSET $2"
        );

        let mut q = sqlx::query_as::<_, SeoBacklinkRow>(&query)
            .bind(limit)
            .bind(offset);

        if let Some(ref status) = filter.status {
            q = q.bind(status);
        }
        if let Some(ref domain) = filter.source_domain {
            q = q.bind(domain);
        }
        if let Some(min_da) = filter.min_da {
            q = q.bind(min_da);
        }

        let items = q.fetch_all(&self.pool).await?;

        let count_query = format!("SELECT COUNT(*) FROM seo_backlinks {where_clause}");
        let mut cq = sqlx::query_as::<_, (i64,)>(&count_query);
        if let Some(ref status) = filter.status {
            cq = cq.bind(status);
        }
        if let Some(ref domain) = filter.source_domain {
            cq = cq.bind(domain);
        }
        if let Some(min_da) = filter.min_da {
            cq = cq.bind(min_da);
        }
        let total = cq.fetch_one(&self.pool).await?.0;

        Ok((items, total))
    }

    pub async fn update(
        &self,
        id: Uuid,
        input: &UpdateSeoBacklink,
    ) -> Result<SeoBacklinkRow, sqlx::Error> {
        sqlx::query_as::<_, SeoBacklinkRow>(&format!(
            "UPDATE seo_backlinks SET status = COALESCE($2, status), anchor_text = COALESCE($3, anchor_text), da_score = COALESCE($4, da_score), last_checked = COALESCE($5, last_checked), updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
        ))
        .bind(id)
        .bind(&input.status)
        .bind(&input.anchor_text)
        .bind(input.da_score)
        .bind(input.last_checked)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM seo_backlinks WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn stats(&self) -> Result<SeoBacklinkStats, sqlx::Error> {
        sqlx::query_as::<_, SeoBacklinkStats>(
            "SELECT COUNT(*)::bigint as total_backlinks, COUNT(*) FILTER (WHERE status = 'active')::bigint as active_backlinks, COUNT(DISTINCT source_domain)::bigint as unique_domains, COALESCE(AVG(da_score)::integer, 0) as avg_da FROM seo_backlinks",
        )
        .fetch_one(&self.pool)
        .await
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeoBacklinkStats {
    pub total_backlinks: i64,
    pub active_backlinks: i64,
    pub unique_domains: i64,
    pub avg_da: i32,
}
