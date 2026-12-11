//! Content blocks (G-STORE-02 slice 1): ordered typed page sections.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow, serde::Serialize)]
pub struct ContentBlockRow {
    pub id: Uuid,
    pub page_key: String,
    pub position: i32,
    pub block_type: String,
    pub payload: serde_json::Value,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

pub struct ContentBlockRepo {
    pool: PgPool,
}

impl ContentBlockRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Enabled blocks for a page, in position order.
    pub async fn list_enabled(&self, page_key: &str) -> Result<Vec<ContentBlockRow>, sqlx::Error> {
        sqlx::query_as::<_, ContentBlockRow>(
            r"SELECT id, page_key, position, block_type, payload, enabled, updated_at
                 FROM content_blocks
                WHERE page_key = $1 AND enabled = true
                ORDER BY position",
        )
        .bind(page_key)
        .fetch_all(&self.pool)
        .await
    }

    /// All blocks for a page (admin view), in position order.
    pub async fn list_all(&self, page_key: &str) -> Result<Vec<ContentBlockRow>, sqlx::Error> {
        sqlx::query_as::<_, ContentBlockRow>(
            r"SELECT id, page_key, position, block_type, payload, enabled, updated_at
                 FROM content_blocks
                WHERE page_key = $1
                ORDER BY position",
        )
        .bind(page_key)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<ContentBlockRow>, sqlx::Error> {
        sqlx::query_as::<_, ContentBlockRow>(
            r"SELECT id, page_key, position, block_type, payload, enabled, updated_at
                 FROM content_blocks WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Create a block at the end of the page's block list.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        page_key: &str,
        block_type: &str,
        payload: &serde_json::Value,
    ) -> Result<ContentBlockRow, sqlx::Error> {
        let (max_pos,): (Option<i32>,) =
            sqlx::query_as("SELECT MAX(position) FROM content_blocks WHERE page_key = $1")
                .bind(page_key)
                .fetch_one(&self.pool)
                .await?;
        let position = max_pos.unwrap_or(-1) + 1;
        sqlx::query_as::<_, ContentBlockRow>(
            r#"INSERT INTO content_blocks (page_key, position, block_type, payload)
                    VALUES ($1, $2, $3, $4)
               RETURNING id, page_key, position, block_type, payload, enabled, updated_at"#,
        )
        .bind(page_key)
        .bind(position)
        .bind(block_type)
        .bind(payload)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn update_payload(
        &self,
        id: Uuid,
        payload: &serde_json::Value,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE content_blocks SET payload = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(payload)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn set_enabled(&self, id: Uuid, enabled: bool) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE content_blocks SET enabled = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Move a block to an explicit position, closing the gap it left.
    pub async fn move_to(&self, id: Uuid, new_position: i32) -> Result<bool, sqlx::Error> {
        let block = self
            .get(id)
            .await?
            .ok_or_else(|| sqlx::Error::RowNotFound)?;
        sqlx::query(
            r"UPDATE content_blocks SET position = position + 1
                WHERE page_key = $1 AND position >= $2 AND position < $3 AND id <> $4",
        )
        .bind(&block.page_key)
        .bind(new_position)
        .bind(block.position)
        .bind(id)
        .execute(&self.pool)
        .await?;
        let result = sqlx::query(
            "UPDATE content_blocks SET position = $2, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(new_position)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Delete and compact the remaining positions.
    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let block = self.get(id).await?.ok_or(sqlx::Error::RowNotFound)?;
        sqlx::query("DELETE FROM content_blocks WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r"UPDATE content_blocks SET position = position - 1
                WHERE page_key = $1 AND position > $2",
        )
        .bind(&block.page_key)
        .bind(block.position)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }
}
