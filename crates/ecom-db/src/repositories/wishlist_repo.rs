//! Repository for the `wishlists` table.
//!
//! Each row represents one product saved by one user.
//! The `(user_id, product_id)` unique index prevents duplicates;
//! `add` uses `ON CONFLICT DO NOTHING` so callers don't need to
//! check existence first.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A wishlist row with joined product information for display.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WishlistItemRow {
    pub wishlist_id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub product_slug: String,
    pub product_image: Option<String>,
    pub product_category: Option<String>,
    pub display_price: Option<Decimal>,
    pub is_active: bool,
    pub added_at: DateTime<Utc>,
}

/// Repository for wishlist database operations.
#[derive(Clone)]
pub struct WishlistRepo {
    pool: PgPool,
}

impl WishlistRepo {
    /// Create a new wishlist repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Add a product to a user's wishlist (idempotent via unique constraint).
    /// Returns `true` if a new row was inserted, `false` if it already existed.
    pub async fn add(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"INSERT INTO wishlists (user_id, product_id)
               VALUES ($1, $2)
               ON CONFLICT (user_id, product_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(product_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Remove a product from a user's wishlist.
    /// Returns `true` if a row was deleted.
    pub async fn remove(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM wishlists WHERE user_id = $1 AND product_id = $2")
            .bind(user_id)
            .bind(product_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// List a user's wishlist items with joined product info, most-recent first.
    pub async fn list_by_user(&self, user_id: Uuid) -> Result<Vec<WishlistItemRow>, sqlx::Error> {
        sqlx::query_as::<_, WishlistItemRow>(
            r"SELECT w.id         AS wishlist_id,
                     p.id         AS product_id,
                     p.name       AS product_name,
                     p.slug       AS product_slug,
                     (p.images -> 0 ->> 'url') AS product_image,
                     NULLIF(p.search_vector::text, '') AS product_category,
                     p.display_price,
                     p.is_active  AS is_active,
                     w.created_at AS added_at
                FROM wishlists w
                JOIN products p ON p.id = w.product_id
               WHERE w.user_id = $1
               ORDER BY w.created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Check whether a product is on a user's wishlist.
    pub async fn contains(&self, user_id: Uuid, product_id: Uuid) -> Result<bool, sqlx::Error> {
        let (exists,): (bool,) = sqlx::query_as(
            r"SELECT EXISTS(
                  SELECT 1 FROM wishlists
                   WHERE user_id = $1 AND product_id = $2
               )",
        )
        .bind(user_id)
        .bind(product_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(exists)
    }

    /// Count the number of items in a user's wishlist.
    pub async fn count(&self, user_id: Uuid) -> Result<i64, sqlx::Error> {
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM wishlists WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// Clear all items from a user's wishlist.
    pub async fn clear(&self, user_id: Uuid) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM wishlists WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Delete all wishlist entries for a product (when product is deleted).
    pub async fn remove_by_product(&self, product_id: Uuid) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM wishlists WHERE product_id = $1")
            .bind(product_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishlist_item_row_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WishlistItemRow>();
    }
}
