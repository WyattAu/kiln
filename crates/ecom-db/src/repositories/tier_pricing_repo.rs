//! Repository for the `product_tier_pricing` table (bulk quantity breaks).

use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct TierPricingRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Option<Uuid>,
    pub min_quantity: i32,
    pub max_quantity: Option<i32>,
    pub discount_percent: rust_decimal::Decimal,
    pub label: Option<String>,
    pub is_active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTierPricing {
    pub product_id: Uuid,
    pub variant_id: Option<Uuid>,
    pub min_quantity: i32,
    pub max_quantity: Option<i32>,
    pub discount_percent: rust_decimal::Decimal,
    pub label: Option<String>,
}

#[derive(Clone)]
pub struct TierPricingRepo {
    pool: PgPool,
}

impl TierPricingRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<TierPricingRow>, sqlx::Error> {
        sqlx::query_as::<_, TierPricingRow>(
            r"SELECT * FROM product_tier_pricing
              WHERE product_id = $1 AND is_active = true
              ORDER BY min_quantity ASC",
        )
        .bind(product_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn list_for_variant(
        &self,
        variant_id: Uuid,
    ) -> Result<Vec<TierPricingRow>, sqlx::Error> {
        sqlx::query_as::<_, TierPricingRow>(
            r"SELECT * FROM product_tier_pricing
              WHERE variant_id = $1 AND is_active = true
              ORDER BY min_quantity ASC",
        )
        .bind(variant_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn create(&self, input: CreateTierPricing) -> Result<TierPricingRow, sqlx::Error> {
        sqlx::query_as::<_, TierPricingRow>(
            r"INSERT INTO product_tier_pricing
                  (product_id, variant_id, min_quantity, max_quantity, discount_percent, label)
               VALUES ($1, $2, $3, $4, $5, $6)
               RETURNING *",
        )
        .bind(input.product_id)
        .bind(input.variant_id)
        .bind(input.min_quantity)
        .bind(input.max_quantity)
        .bind(input.discount_percent)
        .bind(input.label)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("UPDATE product_tier_pricing SET is_active = false WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Find the best applicable tier discount for a given quantity.
    pub async fn find_best_tier(
        &self,
        product_id: Uuid,
        quantity: i32,
    ) -> Result<Option<TierPricingRow>, sqlx::Error> {
        sqlx::query_as::<_, TierPricingRow>(
            r"SELECT * FROM product_tier_pricing
              WHERE product_id = $1 AND is_active = true
                AND min_quantity <= $2
                AND (max_quantity IS NULL OR max_quantity >= $2)
              ORDER BY discount_percent DESC
              LIMIT 1",
        )
        .bind(product_id)
        .bind(quantity)
        .fetch_optional(&self.pool)
        .await
    }
}
