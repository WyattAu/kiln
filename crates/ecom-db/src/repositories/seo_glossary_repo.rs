use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SeoGlossaryRow {
    pub id: Uuid,
    pub term: String,
    pub slug: String,
    pub definition: String,
    pub category: String,
    pub related_products: Vec<String>,
    pub related_terms: Vec<String>,
    pub is_published: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateSeoGlossary {
    pub term: String,
    pub slug: String,
    pub definition: String,
    pub category: Option<String>,
    pub related_products: Option<Vec<String>>,
    pub related_terms: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateSeoGlossary {
    pub term: Option<String>,
    pub definition: Option<String>,
    pub category: Option<String>,
    pub related_products: Option<Vec<String>>,
    pub related_terms: Option<Vec<String>>,
    pub is_published: Option<bool>,
}

const COLUMNS: &str = "id, term, slug, definition, category, related_products, related_terms, is_published, created_at, updated_at";

#[derive(Clone)]
pub struct SeoGlossaryRepo {
    pool: PgPool,
}

impl SeoGlossaryRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get_by_slug(&self, slug: &str) -> Result<Option<SeoGlossaryRow>, sqlx::Error> {
        sqlx::query_as::<_, SeoGlossaryRow>(&format!(
            "SELECT {COLUMNS} FROM seo_glossary WHERE slug = $1"
        ))
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn list_published(
        &self,
        category: Option<&str>,
    ) -> Result<Vec<SeoGlossaryRow>, sqlx::Error> {
        if let Some(cat) = category {
            sqlx::query_as::<_, SeoGlossaryRow>(&format!(
                "SELECT {COLUMNS} FROM seo_glossary WHERE is_published = true AND category = $1 ORDER BY term ASC"
            ))
            .bind(cat)
            .fetch_all(&self.pool)
            .await
        } else {
            sqlx::query_as::<_, SeoGlossaryRow>(&format!(
                "SELECT {COLUMNS} FROM seo_glossary WHERE is_published = true ORDER BY term ASC"
            ))
            .fetch_all(&self.pool)
            .await
        }
    }

    pub async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SeoGlossaryRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, SeoGlossaryRow>(&format!(
            "SELECT {COLUMNS} FROM seo_glossary ORDER BY term ASC LIMIT $1 OFFSET $2"
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM seo_glossary")
            .fetch_one(&self.pool)
            .await?;
        Ok((items, total.0))
    }

    pub async fn insert(&self, input: &CreateSeoGlossary) -> Result<SeoGlossaryRow, sqlx::Error> {
        sqlx::query_as::<_, SeoGlossaryRow>(&format!(
            "INSERT INTO seo_glossary (term, slug, definition, category, related_products, related_terms) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}"
        ))
        .bind(&input.term)
        .bind(&input.slug)
        .bind(&input.definition)
        .bind(input.category.as_deref().unwrap_or("general"))
        .bind(&input.related_products)
        .bind(&input.related_terms)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update(
        &self,
        id: Uuid,
        input: &UpdateSeoGlossary,
    ) -> Result<SeoGlossaryRow, sqlx::Error> {
        sqlx::query_as::<_, SeoGlossaryRow>(&format!(
            "UPDATE seo_glossary SET term = COALESCE($2, term), definition = COALESCE($3, definition), category = COALESCE($4, category), related_products = COALESCE($5, related_products), related_terms = COALESCE($6, related_terms), is_published = COALESCE($7, is_published), updated_at = now() WHERE id = $1 RETURNING {COLUMNS}"
        ))
        .bind(id)
        .bind(&input.term)
        .bind(&input.definition)
        .bind(&input.category)
        .bind(&input.related_products)
        .bind(&input.related_terms)
        .bind(input.is_published)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM seo_glossary WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
