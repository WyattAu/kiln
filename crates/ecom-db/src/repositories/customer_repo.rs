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

/// Customer row plus the windowed total, so listing costs a single
/// round trip instead of list-then-count.
#[derive(Debug, sqlx::FromRow)]
struct CustomerRowWithTotal {
    #[sqlx(flatten)]
    row: CustomerRow,
    total_count: i64,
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
    /// Exclude customers carrying this tag (e.g. `test` — the admin UI's
    /// "Non-test" filter). Additive; default-initialized consumers (export)
    /// are unaffected.
    pub exclude_tag: Option<String>,
    /// Exclude test-domain emails (deployment-configured
    /// `TEST_EMAIL_DOMAINS`, e.g. `@test.com,@t.local,@test.example.com`)
    /// from the listing. Tag filters alone cannot catch e2e/playwright
    /// accounts because nothing auto-tags them — email domains are the
    /// only reliable signal. Same semantics as the orders blotter's
    /// `exclude_test` (`OrderFilters`).
    #[serde(default)]
    pub exclude_test: Option<bool>,
    pub min_orders: Option<i32>,
    pub min_spend: Option<f64>,
    pub sort_by: Option<String>,
}

/// Order statuses that count toward customer stats (orders / spend / first
/// and last order). Deliberately excludes `pending_payment` (not revenue),
/// `cancelled`, `refunded` and `under_review`. Single source of truth for
/// every customer-stats query in this module.
const CUSTOMER_STATS_STATUSES: &str = "('paid','processing','shipped','delivered')";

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

    /// Build the dynamic WHERE conditions for [`Self::list`], assigning
    /// each present filter the next `$N` placeholder (bindings start at
    /// `$3` — `$1`/`$2` are LIMIT/OFFSET). Callers bind values in the same
    /// conditional order; the placeholder numbers stay internal. Extracted
    /// to keep `list` focused on the query shape.
    fn list_conditions(filter: &CustomerFilter) -> Vec<String> {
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
            conditions.push(format!(
                "${bind_idx} = ANY(COALESCE(cm.tags, ARRAY[]::text[]))"
            ));
        }
        if filter.exclude_tag.is_some() {
            bind_idx += 1;
            conditions.push(format!(
                "NOT (${bind_idx} = ANY(COALESCE(cm.tags, ARRAY[]::text[])))"
            ));
        }
        // Email-domain exclusion needs no bind placeholder — the domains
        // are baked into the fragment by `sql_test_email_conditions`.
        if filter.exclude_test.unwrap_or(false) {
            let fragment = ecom_core::tenancy::sql_test_email_conditions("u.email");
            if !fragment.is_empty() {
                conditions.push(format!("({fragment})"));
            }
        }
        if filter.min_orders.is_some() {
            bind_idx += 1;
            conditions.push(format!("COALESCE(st.total_orders, 0) >= ${bind_idx}"));
        }
        if filter.min_spend.is_some() {
            bind_idx += 1;
            conditions.push(format!("COALESCE(st.total_spend, 0) >= ${bind_idx}"));
        }

        conditions
    }

    /// List customers with search, filtering, and sorting.
    ///
    /// Stats (orders / spend / first & last order) are computed LIVE from
    /// `orders` rather than read from the `customer_metadata` cache — the
    /// cache has no writer on the order path, so cached numbers were
    /// permanently zero (2026-09-16 investigation). Attribution rule shared
    /// with `get`/`get_orders`/`refresh_metadata`: an order belongs to the
    /// account when `orders.user_id = users.id`, or when the order predates
    /// user linkage (`user_id IS NULL`) but was placed with the account's
    /// email. Only [`CUSTOMER_STATS_STATUSES`] count.
    pub async fn list(
        &self,
        limit: i64,
        offset: i64,
        filter: &CustomerFilter,
    ) -> Result<(Vec<CustomerRow>, i64), sqlx::Error> {
        let conditions = Self::list_conditions(filter);

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let sort = match filter.sort_by.as_deref() {
            Some("spend") => "st.total_spend DESC",
            Some("orders") => "st.total_orders DESC",
            Some("oldest") => "u.created_at ASC",
            _ => "st.last_order_at DESC NULLS LAST",
        };

        // Single round trip: the windowed COUNT(*) travels with the page.
        // The stats derived table aggregates once per user over BOTH order
        // attribution paths (user_id match, or legacy NULL-user_id rows
        // sharing the account email) so the UNION cannot multiply rows.
        let query = format!(
            "WITH order_stats AS (
                 SELECT o.user_id,
                        COUNT(o.id)::integer AS total_orders,
                        COALESCE(SUM(o.total), 0)::numeric(12,2) AS total_spend,
                        MIN(o.created_at) AS first_order_at,
                        MAX(o.created_at) AS last_order_at
                 FROM orders o
                 WHERE o.user_id IS NOT NULL
                   AND o.status IN {CUSTOMER_STATS_STATUSES}
                 GROUP BY o.user_id
                 UNION ALL
                 SELECT u2.id, 0::integer, 0::numeric(12,2), NULL::timestamptz, NULL::timestamptz
                 FROM orders o2
                 JOIN users u2 ON u2.email = o2.email
                 WHERE o2.user_id IS NULL
                   AND o2.status IN {CUSTOMER_STATS_STATUSES}
                 GROUP BY u2.id
             ),
             st AS (
                 SELECT user_id,
                        SUM(total_orders)::integer AS total_orders,
                        SUM(total_spend)::numeric(12,2) AS total_spend,
                        MIN(first_order_at) AS first_order_at,
                        MAX(last_order_at) AS last_order_at
                 FROM order_stats
                 GROUP BY user_id
             )
             SELECT u.id, u.email, u.first_name, u.last_name, u.role::text,
                    COALESCE(st.total_orders, 0) as total_orders,
                    COALESCE(st.total_spend, 0) as total_spend,
                    st.first_order_at, st.last_order_at,
                    COALESCE(cm.tags, ARRAY[]::text[]) as tags,
                    cm.notes, u.created_at, u.updated_at,
                    COUNT(*) OVER() as total_count
             FROM users u
             LEFT JOIN st ON st.user_id = u.id
             LEFT JOIN customer_metadata cm ON u.id = cm.user_id
             {where_clause}
             ORDER BY {sort}
             LIMIT $1 OFFSET $2"
        );

        let mut q = sqlx::query_as::<_, CustomerRowWithTotal>(&query)
            .bind(limit)
            .bind(offset);

        if let Some(ref search) = filter.search {
            q = q.bind(search);
        }
        if let Some(ref tag) = filter.tag {
            q = q.bind(tag);
        }
        if let Some(ref exclude_tag) = filter.exclude_tag {
            q = q.bind(exclude_tag);
        }
        if let Some(min_orders) = filter.min_orders {
            q = q.bind(min_orders);
        }
        if let Some(min_spend) = filter.min_spend {
            q = q.bind(min_spend);
        }

        let rows = q.fetch_all(&self.pool).await?;
        let total = rows.first().map_or(0, |r| r.total_count);
        let items = rows.into_iter().map(|r| r.row).collect();

        Ok((items, total))
    }

    /// Get a single customer with metadata.
    ///
    /// Stats are computed LIVE with the same attribution rule and status
    /// set as [`Self::list`] — the `customer_metadata` counters are never
    /// consulted (see `list` for why).
    pub async fn get(&self, user_id: Uuid) -> Result<Option<CustomerRow>, sqlx::Error> {
        sqlx::query_as::<_, CustomerRow>(
            // `users.role` is a `user_role` enum; cast to text so sqlx can
            // decode it into `String` (see `list()` above — same reason).
            "SELECT u.id, u.email, u.first_name, u.last_name, u.role::text,
                    COALESCE(s.total_orders, 0) as total_orders,
                    COALESCE(s.total_spend, 0) as total_spend,
                    s.first_order_at, s.last_order_at,
                    COALESCE(cm.tags, ARRAY[]::text[]) as tags,
                    cm.notes, u.created_at, u.updated_at
             FROM users u
             LEFT JOIN customer_metadata cm ON u.id = cm.user_id
             LEFT JOIN LATERAL (
                 SELECT COUNT(o.id)::integer AS total_orders,
                        COALESCE(SUM(o.total), 0)::numeric(12,2) AS total_spend,
                        MIN(o.created_at) AS first_order_at,
                        MAX(o.created_at) AS last_order_at
                 FROM orders o
                 WHERE (o.user_id = u.id OR (o.user_id IS NULL AND o.email = u.email))
                   AND o.status IN ('paid','processing','shipped','delivered')
             ) s ON TRUE
             WHERE u.id = $1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Get order history for a customer.
    ///
    /// History lists ALL statuses (unlike the stats views, which filter to
    /// [`CUSTOMER_STATS_STATUSES`]) and uses the same attribution rule as
    /// the stats queries: `user_id` match first, email fallback for legacy
    /// rows created before order→user linkage existed.
    pub async fn get_orders(
        &self,
        user_id: Uuid,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<CustomerOrderSummary>, sqlx::Error> {
        sqlx::query_as::<_, CustomerOrderSummary>(
            "SELECT o.id, o.order_number, o.status::text as status, o.total,
                    o.payment_method, o.created_at
             FROM orders o
             WHERE o.user_id = $1
                OR (o.user_id IS NULL
                    AND o.email = (SELECT email FROM users WHERE id = $1))
             ORDER BY o.created_at DESC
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
    ///
    /// NOTE: the admin stats views no longer read these counters — they
    /// compute live (see [`Self::list`]). This upsert keeps the cache
    /// roughly current for anything that still reads it, using the same
    /// attribution rule and status set as the live queries so the two
    /// never disagree when both are inspected.
    pub async fn refresh_metadata(&self, email: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO customer_metadata (user_id, total_orders, total_spend, first_order_at, last_order_at)
             SELECT u.id,
                    COALESCE(s.total_orders, 0),
                    COALESCE(s.total_spend, 0),
                    s.first_order_at,
                    s.last_order_at
             FROM users u
             LEFT JOIN LATERAL (
                 SELECT COUNT(o.id)::integer AS total_orders,
                        COALESCE(SUM(o.total), 0)::numeric(12,2) AS total_spend,
                        MIN(o.created_at) AS first_order_at,
                        MAX(o.created_at) AS last_order_at
                 FROM orders o
                 WHERE (o.user_id = u.id OR (o.user_id IS NULL AND o.email = u.email))
                   AND o.status IN ('paid','processing','shipped','delivered')
             ) s ON TRUE
             WHERE u.email = $1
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
