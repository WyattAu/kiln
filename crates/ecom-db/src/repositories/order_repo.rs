use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrderRow {
    pub id: Uuid,
    pub order_number: String,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    pub subtotal: Decimal,
    pub shipping_cost: Decimal,
    pub total: Decimal,
    pub status: String,
    pub secure_token: Uuid,
    pub shipping_address: Option<serde_json::Value>,
    pub billing_address: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrderItemRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub product_variant_id: Uuid,
    pub product_name: String,
    pub variant_name: String,
    pub price: Decimal,
    pub quantity: i32,
    pub batch_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct OrderFilters {
    pub status: Option<String>,
    pub search: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

#[derive(Clone)]
pub struct OrderRepo {
    pool: PgPool,
}

impl OrderRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self, filters: &OrderFilters) -> Result<(Vec<OrderRow>, i64), sqlx::Error> {
        let page = i64::from(filters.page.unwrap_or(1).max(1));
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (page - 1) * limit;

        let rows = sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders ORDER BY created_at DESC LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM orders")
            .fetch_one(&self.pool)
            .await?;
        Ok((rows, count.0))
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get_items(&self, order_id: Uuid) -> Result<Vec<OrderItemRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderItemRow>(
            "SELECT id, order_id, product_variant_id, product_name, variant_name, price, quantity, batch_id, created_at FROM order_items WHERE order_id = $1",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn update_status(&self, id: Uuid, status: &str) -> Result<OrderRow, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"UPDATE orders SET status = $2::order_status, updated_at = now() WHERE id = $1
               RETURNING id, order_number, email, first_name, last_name, phone, notes,
                         subtotal, shipping_cost, total, status::text, secure_token,
                         shipping_address, billing_address, created_at, updated_at",
        )
        .bind(id)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_token(&self, token: Uuid) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE secure_token = $1",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
    }

    /// List orders for a specific user (paginated).
    pub async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<OrderRow>, i64), sqlx::Error> {
        let page = i64::from(page.max(1));
        let limit = i64::from(per_page.clamp(1, 100));
        let offset = (page - 1) * limit;

        let rows = sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2 OFFSET $3",
        )
        .bind(user_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM orders WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?;
        Ok((rows, count.0))
    }

    /// Find an order by `user_id` and `order_number` (for customer order detail).
    pub async fn find_by_user_id_and_order_number(
        &self,
        user_id: Uuid,
        order_number: &str,
    ) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE user_id = $1 AND order_number = $2",
        )
        .bind(user_id)
        .bind(order_number)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find an order by customer email and order number (public lookup).
    pub async fn find_by_email_and_order_number(
        &self,
        email: &str,
        order_number: &str,
    ) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE email = $1 AND order_number = $2",
        )
        .bind(email)
        .bind(order_number)
        .fetch_optional(&self.pool)
        .await
    }

    /// List all orders for a customer by email.
    pub async fn list_by_email(&self, email: &str) -> Result<Vec<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                      subtotal, shipping_cost, total, status::text, secure_token,
                      shipping_address, billing_address, created_at, updated_at
               FROM orders WHERE email = $1 ORDER BY created_at DESC",
        )
        .bind(email)
        .fetch_all(&self.pool)
        .await
    }

    /// Export orders with optional status and date range filters.
    pub async fn export(
        &self,
        status: Option<&str>,
        from_date: Option<&str>,
        to_date: Option<&str>,
    ) -> Result<Vec<OrderRow>, sqlx::Error> {
        let base = r"SELECT id, order_number, email, first_name, last_name, phone, notes,
                     subtotal, shipping_cost, total, status::text, secure_token,
                     shipping_address, billing_address, created_at, updated_at
              FROM orders";
        let orders = match (status, from_date, to_date) {
            (Some(s), Some(f), Some(t)) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE status = $1::order_status AND created_at >= $2::timestamptz AND created_at <= $3::timestamptz ORDER BY created_at DESC")).bind(s).bind(f).bind(t).fetch_all(&self.pool).await?,
            (Some(s), Some(f), None) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE status = $1::order_status AND created_at >= $2::timestamptz ORDER BY created_at DESC")).bind(s).bind(f).fetch_all(&self.pool).await?,
            (Some(s), None, Some(t)) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE status = $1::order_status AND created_at <= $2::timestamptz ORDER BY created_at DESC")).bind(s).bind(t).fetch_all(&self.pool).await?,
            (Some(s), None, None) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE status = $1::order_status ORDER BY created_at DESC")).bind(s).fetch_all(&self.pool).await?,
            (None, Some(f), Some(t)) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE created_at >= $1::timestamptz AND created_at <= $2::timestamptz ORDER BY created_at DESC")).bind(f).bind(t).fetch_all(&self.pool).await?,
            (None, Some(f), None) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE created_at >= $1::timestamptz ORDER BY created_at DESC")).bind(f).fetch_all(&self.pool).await?,
            (None, None, Some(t)) => sqlx::query_as::<_, OrderRow>(&format!("{base} WHERE created_at <= $1::timestamptz ORDER BY created_at DESC")).bind(t).fetch_all(&self.pool).await?,
            (None, None, None) => sqlx::query_as::<_, OrderRow>(&format!("{base} ORDER BY created_at DESC")).fetch_all(&self.pool).await?,
        };
        Ok(orders)
    }

    /// Cancel an order — sets status to `cancelled`.
    pub async fn cancel(&self, id: Uuid) -> Result<OrderRow, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"UPDATE orders SET status = 'cancelled', updated_at = now() WHERE id = $1
               RETURNING id, order_number, email, first_name, last_name, phone, notes,
                         subtotal, shipping_cost, total, status::text, secure_token,
                         shipping_address, billing_address, created_at, updated_at",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Create a full order with items in a single transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_order_with_items(
        &self,
        order_number: &str,
        email: &str,
        first_name: &str,
        last_name: &str,
        phone: Option<&str>,
        notes: Option<&str>,
        subtotal: Decimal,
        shipping_cost: Decimal,
        total: Decimal,
        secure_token: Uuid,
        shipping_address: Option<&serde_json::Value>,
        billing_address: Option<&serde_json::Value>,
        user_id: Option<Uuid>,
        items: &[(Uuid, &str, &str, Decimal, i32)],
    ) -> Result<(Uuid, String, Uuid), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let order_id: Uuid = sqlx::query_scalar(
            r"INSERT INTO orders (order_number, email, first_name, last_name, phone, notes,
                                  subtotal, shipping_cost, total, secure_token,
                                  shipping_address, billing_address, user_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
               RETURNING id",
        )
        .bind(order_number)
        .bind(email)
        .bind(first_name)
        .bind(last_name)
        .bind(phone)
        .bind(notes)
        .bind(subtotal)
        .bind(shipping_cost)
        .bind(total)
        .bind(secure_token)
        .bind(shipping_address)
        .bind(billing_address)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;

        for (vid, pn, vn, price, qty) in items {
            sqlx::query("INSERT INTO order_items (order_id, product_variant_id, product_name, variant_name, price, quantity) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(order_id).bind(vid).bind(*pn).bind(*vn).bind(*price).bind(*qty)
                .execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok((order_id, order_number.to_string(), secure_token))
    }

    // ── Worker methods (called by payment_poller) ────────────────────

    /// Find order info `(id, order_number, email, first_name)` by a crypto payment id.
    pub async fn find_brief_by_payment_id(
        &self,
        payment_id: Uuid,
    ) -> Result<Option<(Uuid, String, String, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, String, String)>(
            r"SELECT o.id, o.order_number, o.email, o.first_name
               FROM orders o JOIN payments p ON p.order_id = o.id WHERE p.id = $1",
        )
        .bind(payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Mark an order paid via its crypto payment id, only if currently `pending_payment`.
    /// Returns rows affected.
    pub async fn mark_paid_by_payment_id_if_pending(
        &self,
        payment_id: Uuid,
    ) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE orders SET status = 'paid'::order_status, updated_at = now()
               WHERE id = (SELECT order_id FROM payments WHERE id = $1)
               AND status = 'pending_payment'::order_status",
        )
        .bind(payment_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    // ── Worker methods (called by subscription_worker) ───────────────

    /// Create an order for a subscription cycle, pulling customer details from
    /// the user record. Returns the new order id.
    pub async fn create_subscription_cycle_order(
        &self,
        order_number: &str,
        total: Decimal,
        secure_token: Uuid,
        user_id: Uuid,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO orders (order_number, email, first_name, last_name, status,
                                  subtotal, shipping_cost, total, secure_token, user_id)
               SELECT
                 $1,
                 u.email,
                 u.first_name,
                 u.last_name,
                 'pending_payment'::order_status,
                 $2,
                 0,
                 $2,
                 $3,
                 $4
               FROM users u WHERE u.id = $5
               RETURNING id",
        )
        .bind(order_number)
        .bind(total)
        .bind(secure_token)
        .bind(user_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Create an order item for a subscription cycle variant.
    pub async fn create_subscription_cycle_order_item(
        &self,
        order_id: Uuid,
        quantity: i32,
        variant_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO order_items (order_id, product_variant_id, product_name, variant_name, price, quantity)
               SELECT $1, pv.id, p.name, pv.name, pv.price, $2
               FROM product_variants pv
               JOIN products p ON p.id = pv.product_id
               WHERE pv.id = $3",
        )
        .bind(order_id)
        .bind(quantity)
        .bind(variant_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Find an order number by its id.
    pub async fn find_order_number_by_id(&self, order_id: Uuid) -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT order_number FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
    }

    // ── Worker methods (called by abandoned_cart_worker) ─────────────

    /// Find abandoned carts: `pending_payment` orders older than `cutoff` that
    /// have not yet had a reminder sent.
    ///
    /// Each row is `(id, order_number, email, first_name, total, secure_token, items_str)`
    /// where `items_str` is a `;;`-separated list of `name|variant|qty|line_total`.
    pub async fn find_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<(Uuid, String, String, String, String, String, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, String, String, String, String, String)>(
            r"SELECT o.id, o.order_number, o.email, o.first_name,
                     CAST(o.total AS TEXT), o.secure_token::TEXT,
                     COALESCE(
                       (SELECT string_agg(
                         oi.product_name || '|' || oi.variant_name || '|' ||
                         CAST(oi.quantity AS TEXT) || '|' ||
                         CAST(oi.price * oi.quantity AS TEXT), ';;')
                         FROM order_items oi WHERE oi.order_id = o.id),
                       ''
                     )
               FROM orders o
              WHERE o.status = 'pending_payment'
                AND o.created_at < $1
                AND o.abandoned_reminder_sent_at IS NULL
              LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark an order's abandoned cart reminder as sent.
    pub async fn mark_abandoned_reminder_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE orders SET abandoned_reminder_sent_at = now() WHERE id = $1")
            .bind(order_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ── Worker methods (called by data_retention) ────────────────────

    /// Anonymize PII on orders older than 2 years (preserves financial records).
    /// Returns the count affected.
    pub async fn anonymize_old_orders(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE orders SET
                email = 'redacted-' || id::text || '@anonymized.local',
                first_name = 'Redacted',
                last_name = 'Redacted',
                phone = NULL,
                notes = NULL,
                shipping_address = NULL,
                billing_address = NULL,
                anonymized_at = now()
             WHERE anonymized_at IS NULL
             AND created_at < now() - INTERVAL '2 years'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
