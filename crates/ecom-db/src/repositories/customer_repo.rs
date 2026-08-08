use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Customer metadata extending the users table with e-commerce fields.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CustomerMetadataRow {
    pub user_id: Uuid,
    pub total_orders: i32,
    pub total_spend: rust_decimal::Decimal,
    pub first_order_at: Option<DateTime<Utc>>,
    pub last_order_at: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Full customer view joining `users` + `customer_metadata` + computed fields.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CustomerRow {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub role: String,
    pub total_orders: i32,
    pub total_spend: rust_decimal::Decimal,
    pub first_order_at: Option<DateTime<Utc>>,
    pub last_order_at: Option<DateTime<Utc>>,
    pub tags: Vec<String>,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Order summary for customer detail view.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CustomerOrderSummary {
    pub id: Uuid,
    pub order_number: String,
    pub status: String,
    pub total: rust_decimal::Decimal,
    pub payment_method: String,
    pub created_at: DateTime<Utc>,
}

/// Update input for customer metadata.
#[derive(Debug, Deserialize)]
pub struct UpdateCustomerMetadata {
    pub tags: Option<Vec<String>>,
    pub notes: Option<String>,
}

/// Filter for customer listing.
#[derive(Debug, Deserialize, Default)]
pub struct CustomerFilter {
    pub search: Option<String>,
    pub tag: Option<String>,
    pub min_orders: Option<i32>,
    pub min_spend: Option<f64>,
    pub sort_by: Option<String>,
}

/// Repository for customer management.
#[derive(Clone)]
pub struct CustomerRepo {
    pool: PgPool,
}

impl CustomerRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List customers with search, filtering, and sorting.
    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &CustomerFilter,
    ) -> Result<(Vec<CustomerRow>, i64), sqlx::Error> {
        let mut conditions = Vec::new();
        let mut bind_idx = 2usize;

        if filter.search.is_some() {
            bind_idx += 1;
            conditions.push(format!(
                "(u.email ILIKE '%' || ${bind_idx} || '%' OR u.first_name ILIKE '%' || ${bind_idx} || '%' OR u.last_name ILIKE '%' || ${bind_idx} || '%')"
            ));
        }
        if filter.tag.is_some() {
            bind_idx += 1;
            conditions.push(format!("${bind_idx} = ANY(cm.tags)"));
        }
        if filter.min_orders.is_some() {
            bind_idx += 1;
            conditions.push(format!("cm.total_orders >= ${bind_idx}"));
        }
        if filter.min_spend.is_some() {
            bind_idx += 1;
            conditions.push(format!("cm.total_spend >= ${bind_idx}"));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let sort = match filter.sort_by.as_deref() {
            Some("spend") => "cm.total_spend DESC",
            Some("orders") => "cm.total_orders DESC",
            Some("oldest") => "u.created_at ASC",
            _ => "cm.last_order_at DESC NULLS LAST",
        };

        let query = format!(
            "SELECT u.id, u.email, u.first_name, u.last_name, u.role::text,
                    COALESCE(cm.total_orders, 0) as total_orders,
                    COALESCE(cm.total_spend, 0) as total_spend,
                    cm.first_order_at, cm.last_order_at,
                    COALESCE(cm.tags, ARRAY[]::text[]) as tags,
                    cm.notes, u.created_at, u.updated_at
             FROM users u
             LEFT JOIN customer_metadata cm ON u.id = cm.user_id
             {where_clause}
             ORDER BY {sort}
             LIMIT $1 OFFSET $2"
        );

        let mut q = sqlx::query_as::<_, CustomerRow>(&query)
            .bind(limit)
            .bind(offset);

        if let Some(ref search) = filter.search {
            q = q.bind(search);
        }
        if let Some(ref tag) = filter.tag {
            q = q.bind(tag);
        }
        if let Some(min_orders) = filter.min_orders {
            q = q.bind(min_orders);
        }
        if let Some(min_spend) = filter.min_spend {
            q = q.bind(min_spend);
        }

        let items = q.fetch_all(&self.pool).await?;

        let count_query = format!(
            "SELECT COUNT(*) FROM users u LEFT JOIN customer_metadata cm ON u.id = cm.user_id {where_clause}"
        );
        let mut cq = sqlx::query_as::<_, (i64,)>(&count_query);
        if let Some(ref search) = filter.search {
            cq = cq.bind(search);
        }
        if let Some(ref tag) = filter.tag {
            cq = cq.bind(tag);
        }
        if let Some(min_orders) = filter.min_orders {
            cq = cq.bind(min_orders);
        }
        if let Some(min_spend) = filter.min_spend {
            cq = cq.bind(min_spend);
        }
        let total = cq.fetch_one(&self.pool).await?.0;

        Ok((items, total))
    }

    /// Get a single customer with metadata.
    pub async fn get(&self, user_id: Uuid) -> Result<Option<CustomerRow>, sqlx::Error> {
        sqlx::query_as::<_, CustomerRow>(
            // `users.role` is a `user_role` enum; cast to text so sqlx can
            // decode it into `String` (see `list()` above — same reason).
            "SELECT u.id, u.email, u.first_name, u.last_name, u.role::text,
                    COALESCE(cm.total_orders, 0) as total_orders,
                    COALESCE(cm.total_spend, 0) as total_spend,
                    cm.first_order_at, cm.last_order_at,
                    COALESCE(cm.tags, ARRAY[]::text[]) as tags,
                    cm.notes, u.created_at, u.updated_at
             FROM users u
             LEFT JOIN customer_metadata cm ON u.id = cm.user_id
             WHERE u.id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Get order history for a customer.
    pub async fn get_orders(
        &self,
        user_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<CustomerOrderSummary>, sqlx::Error> {
        sqlx::query_as::<_, CustomerOrderSummary>(
            "SELECT id, order_number, status, total, payment_method, created_at
             FROM orders
             WHERE email = (SELECT email FROM users WHERE id = $1)
             ORDER BY created_at DESC
             LIMIT $2 OFFSET $3",
        )
        .bind(user_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    /// Update customer metadata (tags, notes).
    pub async fn update_metadata(
        &self,
        user_id: Uuid,
        input: &UpdateCustomerMetadata,
    ) -> Result<CustomerMetadataRow, sqlx::Error> {
        // Upsert metadata
        sqlx::query(
            "INSERT INTO customer_metadata (user_id, tags, notes)
             VALUES ($1, COALESCE($2, ARRAY[]::text[]), $3)
             ON CONFLICT (user_id) DO UPDATE
             SET tags = COALESCE($2, customer_metadata.tags),
                 notes = COALESCE($3, customer_metadata.notes),
                 updated_at = now()",
        )
        .bind(user_id)
        .bind(&input.tags)
        .bind(&input.notes)
        .execute(&self.pool)
        .await?;

        // Return updated metadata
        sqlx::query_as::<_, CustomerMetadataRow>(
            "SELECT user_id, total_orders, total_spend, first_order_at, last_order_at,
                    tags, notes, created_at, updated_at
             FROM customer_metadata WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Refresh customer metadata from order data (call after order creation/refund).
    pub async fn refresh_metadata(&self, email: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO customer_metadata (user_id, total_orders, total_spend, first_order_at, last_order_at)
             SELECT u.id,
                    COUNT(o.id)::integer,
                    COALESCE(SUM(o.total), 0),
                    MIN(o.created_at),
                    MAX(o.created_at)
             FROM users u
             LEFT JOIN orders o ON o.email = u.email
             WHERE u.email = $1
             GROUP BY u.id
             ON CONFLICT (user_id) DO UPDATE
             SET total_orders = EXCLUDED.total_orders,
                 total_spend = EXCLUDED.total_spend,
                 first_order_at = EXCLUDED.first_order_at,
                 last_order_at = EXCLUDED.last_order_at,
                 updated_at = now()",
        )
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Get customer segments (saved filter definitions).
    pub const fn list_segments(&self) -> Result<Vec<serde_json::Value>, sqlx::Error> {
        // For now, return empty - segments can be implemented later
        Ok(vec![])
    }
}

/// Repository for stock adjustments.
#[derive(Clone)]
pub struct StockAdjustmentRepo {
    pool: PgPool,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct StockAdjustmentRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub quantity_change: i32,
    pub reason: String,
    pub adjusted_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct CreateStockAdjustment {
    pub variant_id: Uuid,
    pub quantity_change: i32,
    pub reason: String,
}

impl StockAdjustmentRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a stock adjustment and update the variant stock level.
    pub async fn create(
        &self,
        input: &CreateStockAdjustment,
        adjusted_by: Option<Uuid>,
    ) -> Result<StockAdjustmentRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        // Get product_id from variant
        let variant: (Uuid,) =
            sqlx::query_as("SELECT product_id FROM product_variants WHERE id = $1")
                .bind(input.variant_id)
                .fetch_one(&mut *tx)
                .await?;

        // Insert adjustment record
        let row = sqlx::query_as::<_, StockAdjustmentRow>(
            "INSERT INTO stock_adjustments (product_id, variant_id, quantity_change, reason, adjusted_by)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING id, product_id, variant_id, quantity_change, reason, adjusted_by, created_at",
        )
        .bind(variant.0)
        .bind(input.variant_id)
        .bind(input.quantity_change)
        .bind(&input.reason)
        .bind(adjusted_by)
        .fetch_one(&mut *tx)
        .await?;

        // Update variant stock
        sqlx::query(
            "UPDATE product_variants SET stock = stock + $1, updated_at = now() WHERE id = $2",
        )
        .bind(input.quantity_change)
        .bind(input.variant_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(row)
    }

    /// List adjustment history for a variant.
    pub async fn list_by_variant(
        &self,
        variant_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<StockAdjustmentRow>, sqlx::Error> {
        sqlx::query_as::<_, StockAdjustmentRow>(
            "SELECT id, product_id, variant_id, quantity_change, reason, adjusted_by, created_at
             FROM stock_adjustments
             WHERE variant_id = $1
             ORDER BY created_at DESC
             LIMIT $2 OFFSET $3",
        )
        .bind(variant_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    /// List all adjustments, newest first.
    pub async fn list_all(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<StockAdjustmentRow>, i64), sqlx::Error> {
        let items = sqlx::query_as::<_, StockAdjustmentRow>(
            "SELECT id, product_id, variant_id, quantity_change, reason, adjusted_by, created_at
             FROM stock_adjustments
             ORDER BY created_at DESC
             LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM stock_adjustments")
            .fetch_one(&self.pool)
            .await?;

        Ok((items, total.0))
    }
}
