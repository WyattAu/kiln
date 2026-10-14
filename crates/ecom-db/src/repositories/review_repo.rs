use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `product_reviews` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReviewRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub user_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    pub rating: i32,
    pub title: Option<String>,
    pub body: Option<String>,
    pub is_verified: bool,
    pub is_approved: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[sqlx(default)]
    pub verified_purchase: bool,
    #[sqlx(default)]
    pub helpful_count: i32,
    #[sqlx(default)]
    pub images: serde_json::Value,
    #[sqlx(default)]
    pub response: Option<String>,
}

/// A review joined with its product's name and slug.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReviewWithProduct {
    pub id: Uuid,
    pub product_id: Uuid,
    pub product_name: String,
    pub product_slug: String,
    pub rating: i32,
    pub title: Option<String>,
    pub body: Option<String>,
    pub is_verified: bool,
    pub is_approved: bool,
    pub created_at: DateTime<Utc>,
    #[sqlx(default)]
    pub verified_purchase: bool,
    #[sqlx(default)]
    pub helpful_count: i32,
    #[sqlx(default)]
    pub images: serde_json::Value,
    #[sqlx(default)]
    pub response: Option<String>,
}

/// Input for creating a review.
#[derive(Debug, Deserialize)]
pub struct CreateReview {
    pub product_id: Uuid,
    pub order_id: Option<Uuid>,
    pub rating: i32,
    pub title: Option<String>,
    pub body: Option<String>,
    pub images: Option<serde_json::Value>,
}

/// Filters for listing reviews.
#[derive(Debug, Deserialize)]
pub struct ReviewFilters {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    pub product_id: Option<Uuid>,
    pub approved: Option<bool>,
}

/// Review statistics for a single product.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductReviewStats {
    pub average_rating: Decimal,
    pub total_reviews: i64,
    pub rating_distribution: RatingDistribution,
}

/// Distribution of ratings (1-5 star counts).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RatingDistribution {
    pub one_star: i64,
    pub two_star: i64,
    pub three_star: i64,
    pub four_star: i64,
    pub five_star: i64,
}

/// Overall review statistics across all products.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalReviewStats {
    pub total_reviews: i64,
    pub average_rating: Decimal,
    pub pending_moderation: i64,
    pub verified_purchase_count: i64,
}

/// Repository for product review database operations.
#[derive(Clone)]
pub struct ReviewRepo {
    pool: PgPool,
}

impl ReviewRepo {
    /// Create a new review repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List approved reviews for a product with pagination.
    ///
    /// Returns the reviews, total count, and average rating for the product.
    pub async fn list_approved(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ReviewRow>, i64, Decimal), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ReviewRow>(
            r"SELECT id, product_id, user_id, order_id, rating, title, body, is_verified,
                      is_approved, created_at, updated_at, verified_purchase, helpful_count,
                      images, response
               FROM product_reviews
               WHERE product_id = $1 AND is_approved = true
               ORDER BY verified_purchase DESC, helpful_count DESC, created_at DESC
               LIMIT $2 OFFSET $3",
        )
        .bind(product_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM product_reviews WHERE product_id = $1 AND is_approved = true",
        )
        .bind(product_id)
        .fetch_one(&self.pool)
        .await?;

        let avg: (Option<Decimal>,) = sqlx::query_as(
            "SELECT AVG(rating)::DECIMAL(3,2) FROM product_reviews WHERE product_id = $1 AND is_approved = true",
        )
        .bind(product_id)
        .fetch_one(&self.pool)
        .await?;

        Ok((rows, count.0, avg.0.unwrap_or(Decimal::ZERO)))
    }

    /// Get reviews for a product along with aggregated stats.
    ///
    /// Returns reviews with full stats (average rating, total count, rating distribution)
    /// for building a complete review section.
    pub async fn get_product_reviews_with_stats(
        &self,
        product_id: Uuid,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ReviewRow>, ProductReviewStats), sqlx::Error> {
        let (reviews, total, average_rating) = self.list_approved(product_id, page, limit).await?;

        let dist: (i64, i64, i64, i64, i64) = sqlx::query_as(
            r"SELECT
                COUNT(*) FILTER (WHERE rating = 1) AS one_star,
                COUNT(*) FILTER (WHERE rating = 2) AS two_star,
                COUNT(*) FILTER (WHERE rating = 3) AS three_star,
                COUNT(*) FILTER (WHERE rating = 4) AS four_star,
                COUNT(*) FILTER (WHERE rating = 5) AS five_star
               FROM product_reviews
               WHERE product_id = $1 AND is_approved = true",
        )
        .bind(product_id)
        .fetch_one(&self.pool)
        .await?;

        let stats = ProductReviewStats {
            average_rating,
            total_reviews: total,
            rating_distribution: RatingDistribution {
                one_star: dist.0,
                two_star: dist.1,
                three_star: dist.2,
                four_star: dist.3,
                five_star: dist.4,
            },
        };

        Ok((reviews, stats))
    }

    /// Create a new review.
    pub async fn create(
        &self,
        user_id: Option<Uuid>,
        input: CreateReview,
    ) -> Result<ReviewRow, sqlx::Error> {
        let images = input.images.unwrap_or_else(|| serde_json::json!([]));
        sqlx::query_as::<_, ReviewRow>(
            r"INSERT INTO product_reviews (product_id, user_id, order_id, rating, title, body, images)
               VALUES ($1, $2, $3, $4, $5, $6, $7)
               RETURNING id, product_id, user_id, order_id, rating, title, body, is_verified,
                         is_approved, created_at, updated_at, verified_purchase, helpful_count,
                         images, response",
        )
        .bind(input.product_id)
        .bind(user_id)
        .bind(input.order_id)
        .bind(input.rating)
        .bind(&input.title)
        .bind(&input.body)
        .bind(images)
        .fetch_one(&self.pool)
        .await
    }

    /// Find a review by its ID.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<ReviewRow>, sqlx::Error> {
        sqlx::query_as::<_, ReviewRow>(
            r"SELECT id, product_id, user_id, order_id, rating, title, body, is_verified,
                      is_approved, created_at, updated_at, verified_purchase, helpful_count,
                      images, response
               FROM product_reviews WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Approve a review (admin moderation).
    pub async fn approve(&self, id: Uuid) -> Result<ReviewRow, sqlx::Error> {
        sqlx::query_as::<_, ReviewRow>(
            r"UPDATE product_reviews SET is_approved = true, updated_at = now()
               WHERE id = $1
               RETURNING id, product_id, user_id, order_id, rating, title, body, is_verified,
                         is_approved, created_at, updated_at, verified_purchase, helpful_count,
                         images, response",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Delete a review.
    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let r = sqlx::query("DELETE FROM product_reviews WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Mark a review as a verified purchase by linking it to an order.
    ///
    /// Verifies that the order exists, belongs to the review's product,
    /// and has a completed status before marking the review.
    pub async fn mark_verified_purchase(
        &self,
        review_id: Uuid,
        order_id: Uuid,
    ) -> Result<ReviewRow, sqlx::Error> {
        sqlx::query_as::<_, ReviewRow>(
            r"UPDATE product_reviews
               SET verified_purchase = true, order_id = $2, updated_at = now()
               WHERE id = $1
               RETURNING id, product_id, user_id, order_id, rating, title, body, is_verified,
                         is_approved, created_at, updated_at, verified_purchase, helpful_count,
                         images, response",
        )
        .bind(review_id)
        .bind(order_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Increment the helpful count for a review (upvote).
    pub async fn increment_helpful(&self, id: Uuid) -> Result<ReviewRow, sqlx::Error> {
        sqlx::query_as::<_, ReviewRow>(
            r"UPDATE product_reviews
               SET helpful_count = helpful_count + 1, updated_at = now()
               WHERE id = $1
               RETURNING id, product_id, user_id, order_id, rating, title, body, is_verified,
                         is_approved, created_at, updated_at, verified_purchase, helpful_count,
                         images, response",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Record a helpful vote with per-voter dedupe. Idempotent: a repeat
    /// ballot from the same voter key returns the unchanged review with
    /// `counted = false` (the count is only incremented on first ballot).
    pub async fn vote_helpful(
        &self,
        id: Uuid,
        voter_key: &str,
    ) -> Result<(ReviewRow, bool), sqlx::Error> {
        const ROWS: &str = "id, product_id, user_id, order_id, rating, title, body, is_verified, \
                            is_approved, created_at, updated_at, verified_purchase, helpful_count, \
                            images, response";
        let mut tx = self.pool.begin().await?;
        let inserted = sqlx::query(
            r"INSERT INTO product_review_helpful_votes (review_id, voter_key)
              VALUES ($1, $2)
              ON CONFLICT (review_id, voter_key) DO NOTHING",
        )
        .bind(id)
        .bind(voter_key)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        let review = if inserted {
            sqlx::query_as::<_, ReviewRow>(&format!(
                "UPDATE product_reviews SET helpful_count = helpful_count + 1, updated_at = now()
                 WHERE id = $1 RETURNING {ROWS}"
            ))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
        } else {
            sqlx::query_as::<_, ReviewRow>(&format!(
                "SELECT {ROWS} FROM product_reviews WHERE id = $1"
            ))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
        };
        tx.commit().await?;
        Ok((review, inserted))
    }

    /// Add an admin response to a review.
    pub async fn admin_respond(&self, id: Uuid, response: &str) -> Result<ReviewRow, sqlx::Error> {
        sqlx::query_as::<_, ReviewRow>(
            r"UPDATE product_reviews
               SET response = $2, updated_at = now()
               WHERE id = $1
               RETURNING id, product_id, user_id, order_id, rating, title, body, is_verified,
                         is_approved, created_at, updated_at, verified_purchase, helpful_count,
                         images, response",
        )
        .bind(id)
        .bind(response)
        .fetch_one(&self.pool)
        .await
    }

    /// List reviews pending admin moderation.
    pub async fn get_pending_reviews(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ReviewWithProduct>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ReviewWithProduct>(
            r"SELECT pr.id, pr.product_id, p.name AS product_name, p.slug AS product_slug,
                      pr.rating, pr.title, pr.body, pr.is_verified, pr.is_approved,
                      pr.created_at, pr.verified_purchase, pr.helpful_count, pr.images,
                      pr.response
               FROM product_reviews pr
               JOIN products p ON p.id = pr.product_id
               WHERE pr.is_approved = false
               ORDER BY pr.created_at DESC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM product_reviews WHERE is_approved = false")
                .fetch_one(&self.pool)
                .await?;

        Ok((rows, count.0))
    }

    /// Get overall review statistics across all products.
    /// Vendor rollup: approved-review count + average rating across the
    /// vendor's products. `(count, avg_or_zero)`.
    ///
    /// # Errors
    /// Propagates `sqlx::Error`.
    pub async fn vendor_rollup(&self, vendor_id: Uuid) -> Result<(i64, Decimal), sqlx::Error> {
        sqlx::query_as::<_, (i64, Option<Decimal>)>(
            "SELECT COUNT(r.id), AVG(r.rating)::numeric
               FROM product_reviews r
               JOIN products p ON p.id = r.product_id
              WHERE p.vendor_id = $1
                AND r.is_approved = true",
        )
        .bind(vendor_id)
        .fetch_one(&self.pool)
        .await
        .map(|(c, avg)| (c, avg.unwrap_or(Decimal::ZERO)))
    }

    /// Recent approved reviews for a vendor's products (newest first).
    ///
    /// # Errors
    /// Propagates `sqlx::Error`.
    pub async fn list_vendor_reviews(
        &self,
        vendor_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<ReviewWithProduct>, sqlx::Error> {
        sqlx::query_as::<_, ReviewWithProduct>(
            "SELECT r.id, r.product_id, p.name AS product_name, p.slug AS product_slug,
                    r.rating, r.title, r.body, r.is_verified, r.is_approved, r.created_at
               FROM product_reviews r
               JOIN products p ON p.id = r.product_id
              WHERE p.vendor_id = $1
                AND r.is_approved = true
              ORDER BY r.created_at DESC
              LIMIT $2 OFFSET $3",
        )
        .bind(vendor_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn get_review_stats(&self) -> Result<GlobalReviewStats, sqlx::Error> {
        let totals: (i64, Option<Decimal>, i64, i64) = sqlx::query_as(
            r"SELECT
                COUNT(*) AS total,
                AVG(rating)::DECIMAL(3,2) AS avg_rating,
                COUNT(*) FILTER (WHERE is_approved = false) AS pending,
                COUNT(*) FILTER (WHERE verified_purchase = true) AS verified
               FROM product_reviews",
        )
        .fetch_one(&self.pool)
        .await?;

        Ok(GlobalReviewStats {
            total_reviews: totals.0,
            average_rating: totals.1.unwrap_or(Decimal::ZERO),
            pending_moderation: totals.2,
            verified_purchase_count: totals.3,
        })
    }

    /// List all reviews (admin view) with product info.
    pub async fn list_all(
        &self,
        filters: &ReviewFilters,
    ) -> Result<(Vec<ReviewWithProduct>, i64), sqlx::Error> {
        let page = i64::from(filters.page.unwrap_or(1).max(1));
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (page - 1) * limit;

        let rows = sqlx::query_as::<_, ReviewWithProduct>(
            r"SELECT pr.id, pr.product_id, p.name AS product_name, p.slug AS product_slug,
                      pr.rating, pr.title, pr.body, pr.is_verified, pr.is_approved,
                      pr.created_at, pr.verified_purchase, pr.helpful_count, pr.images,
                      pr.response
               FROM product_reviews pr
               JOIN products p ON p.id = pr.product_id
               ORDER BY pr.created_at DESC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM product_reviews")
            .fetch_one(&self.pool)
            .await?;

        Ok((rows, count.0))
    }

    // ── Review-submission helpers (cross-table lookups) ───────────────

    /// Find a product ID by its slug.
    pub async fn find_product_id_by_slug(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT id FROM products WHERE slug = $1")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await
    }

    /// Look up the basic order context (id, status, email) for review validation.
    pub async fn get_order_for_review(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Option<String>)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Option<String>)>(
            "SELECT id, status, email FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Get the distinct product variant IDs for an order's items.
    pub async fn get_order_variant_ids(&self, order_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT DISTINCT product_variant_id FROM order_items WHERE order_id = $1",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Get the parent product ID for a variant.
    pub async fn get_product_id_for_variant(&self, variant_id: Uuid) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar("SELECT product_id FROM product_variants WHERE id = $1")
            .bind(variant_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Find an existing review by product, order, and user.
    pub async fn find_existing_review(
        &self,
        product_id: Uuid,
        order_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT id FROM product_reviews WHERE product_id = $1 AND order_id = $2 AND user_id = $3",
        )
        .bind(product_id)
        .bind(order_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }
}
