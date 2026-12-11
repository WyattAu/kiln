use chrono::{DateTime, Utc};
use ecom_core::order_status::OrderStatus;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

use super::create_order_input::CreateOrderInput;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrderRow {
    pub id: Uuid,
    pub order_number: String,
    pub email: String,
    /// Owning customer account (NULL for guest orders).
    pub user_id: Option<Uuid>,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    pub gift_wrap: bool,
    pub gift_message: Option<String>,
    pub subtotal: Decimal,
    pub shipping_cost: Decimal,
    pub total: Decimal,
    /// Discount applied from a promo code (0 when none).
    pub discount_amount: Decimal,
    /// The promo code text (e.g. `"SAVE10"`), if one was applied.
    pub promo_code: Option<String>,
    /// Customer opted into the shipping-insurance guarantee at checkout.
    pub insurance_enabled: bool,
    /// Snapshot of the insurance fee charged (brand-config `insurance_cost`).
    pub insurance_fee: Decimal,
    /// Refund-quota credit applied at creation (reduces `total`).
    pub credit_applied: Decimal,
    /// When the customer reported their wire transfer as sent via the
    /// "Transfer Complete" button. `None` = not reported yet.
    pub wire_payment_reported_at: Option<DateTime<Utc>>,
    pub status: String,
    pub secure_token: Uuid,
    pub shipping_address: Option<serde_json::Value>,
    pub billing_address: Option<serde_json::Value>,
    pub payment_method: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Invoice number (e.g. `INV-202607-00001`) — `None` if not yet invoiced.
    pub invoice_number: Option<String>,
    /// Timestamp when the invoice email was sent — `None` if not sent.
    pub invoice_sent_at: Option<DateTime<Utc>>,
    /// Timestamp when the "order shipped" email was manually sent — `None` if not sent.
    pub shipping_email_sent_at: Option<DateTime<Utc>>,
    /// Timestamp when the "order delivered" email was manually sent — `None` if not sent.
    pub delivered_email_sent_at: Option<DateTime<Utc>>,
    /// Locale used for transactional email rendering (e.g. `"en"`, `"de"`).
    /// Set by the frontend at order creation; defaults to English via the
    /// migration. Workers read this to pick the right translation catalog.
    pub locale: String,
    /// Customer's chosen display currency (see `FX_DISPLAY_CURRENCIES`) — the
    /// FX-lock currency captured at `OrderCreate`.
    pub display_currency: String,
    /// Display total in `display_currency` (GBP total × locked rate).
    pub display_total: Decimal,
    /// Locked GBP→display rate at `OrderCreate`.
    pub fx_rate_locked: Decimal,
    /// When the rate was locked.
    pub fx_rate_locked_at: DateTime<Utc>,
    /// Rate-source identifier (e.g. `ecb_14:15+boe_16:00`).
    pub fx_rate_source: String,
    /// When the 30-minute lock expires.
    pub fx_rate_lock_expires_at: DateTime<Utc>,
    /// Fulfilment strategy owning this order (`shipment`/`collection`/
    /// `locker`/`dispatch`). Legacy rows read as `shipment` via the column
    /// default.
    pub fulfilment_method: String,
    /// Marketplace vendor (single-vendor orders); `None` = operator-direct.
    pub vendor_id: Option<Uuid>,
    /// Locker destination for `fulfilment_method = "locker"`.
    pub locker_site_id: Option<Uuid>,
    /// Scheduled fire-at time (Wave E2; `None` = ASAP).
    #[sqlx(default)]
    pub scheduled_for: Option<DateTime<Utc>>,
    /// When the releaser worker pinged the release (Wave E2).
    #[sqlx(default)]
    pub scheduled_release_notified_at: Option<DateTime<Utc>>,
    /// Customer tip for the courier (Wave E3; already inside `total`).
    #[sqlx(default)]
    pub tip_amount: Decimal,
    /// Delivery address snapshot (dispatch/vendor-delivery; Wave M2).
    #[sqlx(default)]
    pub delivery_address: Option<serde_json::Value>,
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
    /// Product variant image URL from `product_variants.image_url` (empty
    /// when the variant has no image or the join misses). Used by email
    /// templates to render item thumbnails.
    pub image_url: Option<String>,
    /// Customer special instructions for this line ("no onions").
    pub notes: Option<String>,
    /// Paid extras snapshot at order time ([{"name","price"},...]).
    pub extras: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct OrderFilters {
    pub status: Option<String>,
    pub search: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    /// Only wire-transfer orders the customer reported as sent (via the
    /// "Transfer Complete" button) that are still awaiting confirmation.
    #[serde(default)]
    pub wire_reported: Option<bool>,
    /// Exclude internal/test orders (deployment-configured
    /// `TEST_EMAIL_DOMAINS`) from admin listings.
    #[serde(default)]
    pub exclude_test: Option<bool>,
    /// Marketplace scoping: only orders belonging to this vendor.
    #[serde(default)]
    pub vendor_id: Option<Uuid>,
    /// Created-at window (RFC 3339), inclusive.
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    /// Created-at window upper bound (RFC 3339), inclusive.
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct AbandonedCartFilters {
    pub search: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

/// Push the shared `WHERE` clauses for the admin order listing onto `b`.
/// Parameterized `status`/`search` values are pushed via `push_bind` so
/// `QueryBuilder` numbers the placeholders and binds them in one pass.
#[allow(unused_assignments)]
fn push_order_conditions<'a>(b: &mut sqlx::QueryBuilder<'a, sqlx::Postgres>, f: &'a OrderFilters) {
    let mut first = true;
    macro_rules! cond {
        ($text:expr) => {{
            b.push(if first { " WHERE " } else { " AND " });
            b.push($text);
            first = false;
        }};
    }

    if f.wire_reported.unwrap_or(false) {
        cond!(
            "status = 'pending_payment'::order_status AND payment_method = 'wire_transfer' AND wire_payment_reported_at IS NOT NULL"
        );
    }
    if let Some(status) = f.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        b.push(if first { " WHERE " } else { " AND " });
        b.push("status = ").push_bind(status).push("::order_status");
        first = false;
    }
    if let Some(q) = f.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        b.push(if first { " WHERE " } else { " AND " });
        b.push("(email ILIKE ")
            .push_bind(format!("%{q}%"))
            .push(" OR order_number ILIKE ")
            .push_bind(format!("%{q}%"))
            .push(")");
        first = false;
    }
    if f.exclude_test.unwrap_or(false) {
        cond!(&ecom_core::tenancy::sql_test_email_conditions("email"));
    }
    if let Some(vid) = f.vendor_id {
        b.push(if first { " WHERE " } else { " AND " });
        b.push("vendor_id = ").push_bind(vid);
        first = false;
    }
    if let Some(from) = f.from {
        b.push(if first { " WHERE " } else { " AND " });
        b.push("created_at >= ").push_bind(from);
        first = false;
    }
    if let Some(to) = f.to {
        b.push(if first { " WHERE " } else { " AND " });
        b.push("created_at <= ").push_bind(to);
        first = false;
    }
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
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (i64::from(filters.page.unwrap_or(1).max(1)) - 1) * limit;

        let mut data = sqlx::QueryBuilder::new(
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
               FROM orders",
        );
        push_order_conditions(&mut data, filters);
        data.push(" ORDER BY created_at DESC LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);
        let rows = data
            .build_query_as::<OrderRow>()
            .fetch_all(&self.pool)
            .await?;

        let mut count = sqlx::QueryBuilder::new("SELECT COUNT(*) FROM orders");
        push_order_conditions(&mut count, filters);
        let total: i64 = count.build_query_scalar().fetch_one(&self.pool).await?;

        Ok((rows, total))
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
               FROM orders WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get_items(&self, order_id: Uuid) -> Result<Vec<OrderItemRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderItemRow>(
            "SELECT oi.id, oi.order_id, oi.product_variant_id, oi.product_name, \
                    oi.variant_name, oi.price, oi.quantity, oi.batch_id, \
                    oi.created_at, pv.image_url, oi.notes, oi.extras \
             FROM order_items oi \
             LEFT JOIN product_variants pv ON pv.id = oi.product_variant_id \
             WHERE oi.order_id = $1",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn update_status(&self, id: Uuid, status: &str) -> Result<OrderRow, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"UPDATE orders SET status = $2::order_status, updated_at = now() WHERE id = $1
               RETURNING id, order_number, email, user_id, first_name, last_name, phone, notes,
                   gift_wrap, gift_message,
                         subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                         shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address",
        )
        .bind(id)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    /// Atomically apply a **lifecycle-validated** status transition.
    ///
    /// Reads the current status under a row lock, validates the move
    /// against the order lifecycle (`OrderStatus::transition_to`), and
    /// claims the write with `WHERE status = $current` — the same
    /// check-under-lock shape as `mark_paid_if_unpaid`. Returns `false`
    /// when the transition is illegal for the current state (or the order
    /// is gone): the caller logs and moves on instead of writing a
    /// backward or fabricated transition.
    ///
    /// The unguarded [`Self::update_status`] stays for the admin escape
    /// hatch, which validates through `transition_to` at the route layer
    /// and deliberately allows every legal jump an operator may need.
    pub async fn update_status_checked(
        &self,
        id: Uuid,
        to: OrderStatus,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let current: Option<(OrderStatus,)> =
            sqlx::query_as("SELECT status FROM orders WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((from,)) = current else {
            tx.rollback().await?;
            return Ok(false);
        };
        let Ok(next) = from.transition_to(to) else {
            tx.rollback().await?;
            return Ok(false);
        };
        let updated = sqlx::query(
            "UPDATE orders SET status = $2, updated_at = now()
              WHERE id = $1 AND status = $3",
        )
        .bind(id)
        .bind(next)
        .bind(from)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(updated > 0)
    }

    /// Atomically claim a pending order for payment confirmation.
    ///
    /// Returns `true` only for the caller that changed the order state. This
    /// prevents duplicate webhook deliveries from sending duplicate payment
    /// emails, invoices, or notifications.
    ///
    /// The claim and its `order.paid` domain event commit atomically via a
    /// CTE (the transactional-outbox pattern): the event lands iff the
    /// claim wins, and the realtime publisher relays it afterwards.
    pub async fn mark_paid_if_unpaid(&self, id: Uuid, provider: &str) -> Result<bool, sqlx::Error> {
        let event_id = Uuid::now_v7();
        let result = sqlx::query(
            r"WITH claimed AS (
                   UPDATE orders
                      SET status = 'paid'::order_status, updated_at = now()
                    WHERE id = $1
                      AND status IN ('pending_payment', 'under_review')
                 RETURNING id
               )
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $2,
                      'order:' || $1::text,
                      'order.paid',
                      jsonb_build_object('order_id', $1::text, 'provider', $3)
                 FROM claimed
                 RETURNING id",
        )
        .bind(id)
        .bind(event_id)
        .bind(provider)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn find_by_token(&self, token: Uuid) -> Result<Option<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
               FROM orders WHERE secure_token = $1",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
    }

    /// Record that the customer reported their wire transfer as sent via
    /// the "Transfer Complete" button. Idempotent: returns `false` when the
    /// order was already reported.
    pub async fn mark_wire_payment_reported(
        &self,
        order_id: Uuid,
        reported_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE orders
                  SET wire_payment_reported_at = $2, updated_at = now()
                WHERE id = $1 AND wire_payment_reported_at IS NULL",
        )
        .bind(order_id)
        .bind(reported_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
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
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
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
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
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
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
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
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
               FROM orders WHERE email = $1 ORDER BY created_at DESC",
        )
        .bind(email)
        .fetch_all(&self.pool)
        .await
    }

    /// Export orders with optional status and date range filters.
    /// Export orders as CSV source rows with hard memory bounds.
    ///
    /// **Memory safety:** absent date filters default to the last 30 days,
    /// and the result is hard-capped at 5001 rows (one sentinel past the
    /// 5000-row export limit, so the caller can detect truncation). The
    /// previous implementation fetched the ENTIRE orders table (34 columns,
    /// including JSONB shipping/billing addresses and notes) into memory on
    /// the `(None, None, None)` branch — a single export would allocate
    /// 200+ MB and OOM the 512 MB instance.
    pub async fn export(
        &self,
        status: Option<&str>,
        from_date: Option<&str>,
        to_date: Option<&str>,
    ) -> Result<Vec<OrderRow>, sqlx::Error> {
        const EXPORT_LIMIT_PLUS_ONE: u32 = 5001;
        let now = chrono::Utc::now();
        let from = from_date.map_or_else(
            || (now - chrono::Duration::days(30)).to_rfc3339(),
            str::to_string,
        );
        let to = to_date.map_or_else(|| now.to_rfc3339(), str::to_string);

        let base = r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                     subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                     shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
              FROM orders WHERE created_at >= $1::timestamptz AND created_at <= $2::timestamptz";
        let orders = if let Some(s) = status {
            let sql = format!(
                "{base} AND status = $3::order_status ORDER BY created_at DESC LIMIT {EXPORT_LIMIT_PLUS_ONE}"
            );
            sqlx::query_as::<_, OrderRow>(&sql)
                .bind(&from)
                .bind(&to)
                .bind(s)
                .fetch_all(&self.pool)
                .await?
        } else {
            let sql = format!("{base} ORDER BY created_at DESC LIMIT {EXPORT_LIMIT_PLUS_ONE}");
            sqlx::query_as::<_, OrderRow>(&sql)
                .bind(&from)
                .bind(&to)
                .fetch_all(&self.pool)
                .await?
        };
        Ok(orders)
    }

    /// Cancel an order — sets status to `cancelled`.
    pub async fn cancel(&self, id: Uuid) -> Result<OrderRow, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"UPDATE orders SET status = 'cancelled', updated_at = now() WHERE id = $1
               RETURNING id, order_number, email, user_id, first_name, last_name, phone, notes,
                   gift_wrap, gift_message,
                         subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                         shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Create a full order with items (and optional promo usage + affiliate
    /// referral) in a single atomic transaction.
    ///
    /// All side effects — line items, `promo_code_usages` row, and
    /// `affiliate_referrals` row — are committed together with the order
    /// header, or rolled back together on any failure. There is no path
    /// that can leave a promo usage recorded against a non-existent order,
    /// or vice versa.
    ///
    /// See [`CreateOrderInput`] for the full parameter contract.
    #[allow(clippy::too_many_lines)]
    pub async fn create_order_with_items(
        &self,
        input: &CreateOrderInput<'_>,
    ) -> Result<(Uuid, String, Uuid), sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        let (promo_code_id, promo_code, promo_discount, free_shipping) = input
            .applied_promo
            .as_ref()
            .map_or((None, None, Decimal::ZERO, false), |p| {
                (
                    Some(p.promo_code_id),
                    Some(p.code.clone()),
                    p.discount_amount,
                    p.free_shipping,
                )
            });
        // Sitewide automatic discount (Black Friday): the caller resolves
        // winner-takes-all before constructing the input, so plain addition
        // here can never stack. Stored with `promo_code(_id)` NULL.
        let discount_amount = promo_discount + input.auto_discount;

        let order_id: Uuid = sqlx::query_scalar(
            r"INSERT INTO orders (order_number, email, first_name, last_name, phone, notes,
                                  subtotal, shipping_cost, total, secure_token,
                                  insurance_enabled, insurance_fee,
                                  shipping_address, billing_address, user_id, payment_method,
                                  promo_code_id, promo_code, discount_amount, free_shipping, referral_code,
                                  locale, display_currency, display_total, fx_rate_locked,
                                  fx_rate_locked_at, fx_rate_source, fx_rate_lock_expires_at,
                                  consent_age, consent_research, consent_terms, consent_ads,
                                  fulfilment_method, vendor_id, locker_site_id, scheduled_for, tip_amount, delivery_address,
                                  gift_wrap, gift_message)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                       $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28,
                       $29, $30, $31, $32, $33, $34, $35, $36, $37, $38, $39, $40)
               RETURNING id",
        )
        .bind(input.order_number)
        .bind(input.email)
        .bind(input.first_name)
        .bind(input.last_name)
        .bind(input.phone)
        .bind(input.notes)
        .bind(input.subtotal)
        .bind(input.shipping_cost)
        .bind(input.total)
        .bind(input.secure_token)
        .bind(input.shipping_insurance)
        .bind(input.insurance_fee)
        .bind(input.shipping_address)
        .bind(input.billing_address)
        .bind(input.user_id)
        .bind(input.payment_method)
        .bind(promo_code_id)
        .bind(promo_code)
        .bind(discount_amount)
        .bind(free_shipping)
        .bind(input.referral_code)
        .bind(input.locale)
        .bind(input.display_currency)
        .bind(input.display_total)
        .bind(input.fx_rate_locked)
        .bind(input.fx_rate_locked_at)
        .bind(input.fx_rate_source)
        .bind(input.fx_rate_lock_expires_at)
        .bind(input.consent_age)
        .bind(input.consent_research)
        .bind(input.consent_terms)
        .bind(input.consent_ads)
        // fulfilment_method is column $34, vendor_id $35, locker_site_id $36,
        // scheduled_for $36, tip_amount $37.
        .bind(input.fulfilment_method)
        .bind(input.vendor_id)
        .bind(input.locker_site_id)
        .bind(input.scheduled_for)
        .bind(input.tip_amount)
        .bind(input.delivery_address)
        .bind(input.gift_wrap)
        .bind(input.gift_message)
        .fetch_one(&mut *tx)
        .await?;

        // Line items.
        for (vid, pn, vn, price, qty, notes, extras) in input.items {
            sqlx::query(
                r"INSERT INTO order_items
                       (order_id, product_variant_id, product_name, variant_name, price, quantity, notes, extras)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(order_id)
            .bind(vid)
            .bind(*pn)
            .bind(*vn)
            .bind(*price)
            .bind(*qty)
            .bind(notes)
            .bind(extras)
            .execute(&mut *tx)
            .await?;
        }

        // Promo usage (same tx → cannot leak if order insert rolls back).
        if let Some(promo) = &input.applied_promo {
            sqlx::query(
                r"INSERT INTO promo_code_usages
                       (promo_code_id, order_id, user_email, discount_applied)
                   VALUES ($1, $2, $3, $4)",
            )
            .bind(promo.promo_code_id)
            .bind(order_id)
            .bind(input.email)
            .bind(promo.discount_amount)
            .execute(&mut *tx)
            .await?;
        }

        // Affiliate referral (same tx). Look up active affiliate by code;
        // silently no-op if the code is unknown or the affiliate is inactive,
        // so checkout never fails on a stale cookie.
        if let Some(ref_code) = input.referral_code.filter(|s| !s.trim().is_empty()) {
            let affiliate: Option<(Uuid, Decimal)> = sqlx::query_as(
                r"SELECT id, commission_percent FROM affiliates
                    WHERE code = UPPER($1) AND is_active = true",
            )
            .bind(ref_code.trim())
            .fetch_optional(&mut *tx)
            .await?;

            if let Some((affiliate_id, commission_percent)) = affiliate {
                let commission = input.total * commission_percent / Decimal::from(100);
                // UNIQUE(order_id) means a re-insert becomes a no-op.
                sqlx::query(
                    r"INSERT INTO affiliate_referrals
                           (affiliate_id, order_id, order_total, commission_amount)
                       VALUES ($1, $2, $3, $4)
                       ON CONFLICT (order_id) DO NOTHING",
                )
                .bind(affiliate_id)
                .bind(order_id)
                .bind(input.total)
                .bind(commission)
                .execute(&mut *tx)
                .await?;

                tracing::info!(
                    affiliate_id = %affiliate_id,
                    order_id = %order_id,
                    commission = %commission,
                    "Affiliate referral recorded atomically with order"
                );
            }
        }

        // ── Refund quota (store credit) ─────────────────────────────
        // Atomic with order creation: lock the account, apply up to the
        // remaining total, deduct the balance, record the ledger row, and
        // reduce the order's total + FX-locked display_total. Guests and
        // opted-out flows skip this block entirely.
        if input.apply_credit
            && let Some(user_id) = input.user_id
        {
            let balance: Decimal = sqlx::query_scalar(
                "SELECT balance FROM store_credit_accounts WHERE user_id = $1 FOR UPDATE",
            )
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(Decimal::ZERO);
            let applied = input.total.min(balance);
            if applied > Decimal::ZERO {
                let new_total = input.total - applied;
                let new_display = (new_total * input.fx_rate_locked).round_dp(2);
                sqlx::query(
                    r"UPDATE orders
                         SET credit_applied = $2, total = $3, display_total = $4, updated_at = now()
                       WHERE id = $1",
                )
                .bind(order_id)
                .bind(applied)
                .bind(new_total)
                .bind(new_display)
                .execute(&mut *tx)
                .await?;
                let new_balance: Decimal = sqlx::query_scalar(
                    r"UPDATE store_credit_accounts
                         SET balance = balance - $2, updated_at = now()
                       WHERE user_id = $1
                       RETURNING balance",
                )
                .bind(user_id)
                .bind(applied)
                .fetch_one(&mut *tx)
                .await?;
                sqlx::query(
                    r"INSERT INTO store_credit_transactions
                           (user_id, amount, balance_after, reason, order_id)
                       VALUES ($1, -$2, $3, 'redemption', $4)",
                )
                .bind(user_id)
                .bind(applied)
                .bind(new_balance)
                .bind(order_id)
                .execute(&mut *tx)
                .await?;
                tracing::info!(
                    order_id = %order_id,
                    user_id = %user_id,
                    credit_applied = %applied,
                    new_total = %new_total,
                    "Refund quota applied to order"
                );
            }
        }

        // ── Analytics: attribution + status history (same tx) ──────
        // Durable attribution snapshot so revenue is always attributable
        // to an acquisition channel. First-touch / last-touch channels are
        // collapsed to the client-supplied channel (the frontend persists
        // first-touch attribution); the raw UTM fields are stored verbatim.
        if let Some(attr) = &input.attribution {
            let channel = attr.channel.unwrap_or("direct");
            let utm_campaign = attr.utm_campaign;
            let visitor_id = attr.visitor_id;
            // Column is UUID; the frontend sends a string that may be
            // empty or non-UUID — parse or NULL (a text bind hard-errors
            // the whole INSERT, 500ing order creation).
            let client_session_id = attr
                .client_session_id
                .and_then(|s| uuid::Uuid::parse_str(s).ok());
            let referrer = attr.referrer;
            let landing_path = attr.landing_path;
            sqlx::query(
                r"INSERT INTO order_attribution
                       (order_id, visitor_id, client_session_id, first_touch_channel,
                        last_touch_channel, last_non_direct_channel, first_touch_campaign_id,
                        last_touch_campaign_id, last_non_direct_campaign_id,
                        touchpoint_count, touchpoints)
                   VALUES ($1, $2, $3, $4, $4, $4, $5, $5, $5, 1,
                           jsonb_build_object('referrer', $6, 'landing_path', $7))
                   ON CONFLICT (order_id) DO NOTHING",
            )
            .bind(order_id)
            .bind(visitor_id)
            .bind(client_session_id)
            .bind(channel)
            .bind(utm_campaign)
            .bind(referrer)
            .bind(landing_path)
            .execute(&mut *tx)
            .await?;
        }

        // Order status history is recorded by the `orders` trigger
        // (order_status_history) for every INSERT/status UPDATE, so all
        // transition paths — creation, payment, admin, cancel, refund —
        // are captured in one place.

        // `order.created` domain event — same transaction as the order
        // itself (transactional outbox; the publisher relays it to the
        // realtime hub after commit).
        super::event_outbox_repo::EventOutboxRepo::insert_within_tx(
            &mut tx,
            Uuid::now_v7(),
            &format!("order:{order_id}"),
            "order.created",
            &serde_json::json!({
                "order_id": order_id.to_string(),
                "order_number": input.order_number,
                "total": input.total.to_string(),
            }),
        )
        .await?;

        tx.commit().await?;
        Ok((order_id, input.order_number.to_string(), input.secure_token))
    }

    // ── Worker methods (called by payment_poller) ────────────────────

    /// Find order info `(id, order_number, email, first_name, shipping_cost, locale,
    /// secure_token, created_at, shipping_address)` by a crypto payment id. The locale is
    /// used by the payment poller to render the customer's email in their language.
    pub async fn find_brief_by_payment_id(
        &self,
        payment_id: Uuid,
    ) -> Result<
        Option<(
            Uuid,
            String,
            String,
            String,
            Decimal,
            Decimal,
            String,
            String,
            DateTime<Utc>,
            Option<serde_json::Value>,
        )>,
        sqlx::Error,
    > {
        sqlx::query_as::<
            _,
            (
                Uuid,
                String,
                String,
                String,
                Decimal,
                Decimal,
                String,
                String,
                DateTime<Utc>,
                Option<serde_json::Value>,
            ),
        >(
            r"SELECT o.id, o.order_number, o.email, o.first_name, o.shipping_cost, o.total, o.locale,
                      o.secure_token::TEXT, o.created_at, o.shipping_address
               FROM orders o JOIN payments p ON p.order_id = o.id WHERE p.id = $1",
        )
        .bind(payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Mark an order paid via its crypto payment id, only if currently `pending_payment`.
    /// Returns rows affected.
    ///
    /// Claim and `order.paid` event commit atomically (CTE outbox, see
    /// [`Self::mark_paid_if_unpaid`]).
    pub async fn mark_paid_by_payment_id_if_pending(
        &self,
        payment_id: Uuid,
    ) -> Result<u64, sqlx::Error> {
        let event_id = Uuid::now_v7();
        let result = sqlx::query(
            r"WITH target AS (
                   SELECT o.id, p.id IS NOT NULL AS via_payment
                     FROM orders o
                     JOIN payments p ON p.order_id = o.id
                    WHERE p.id = $1
                      AND o.status = 'pending_payment'::order_status
                   FOR UPDATE OF o SKIP LOCKED
               ),
               claimed AS (
                   UPDATE orders
                      SET status = 'paid'::order_status, updated_at = now()
                     WHERE id IN (SELECT id FROM target)
                 RETURNING id
               )
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $2,
                      'order:' || id::text,
                      'order.paid',
                      jsonb_build_object('order_id', id::text, 'provider', 'crypto')
                 FROM claimed
                 RETURNING id",
        )
        .bind(payment_id)
        .bind(event_id)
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
    /// Returns structured rows — items arrive as a JSON array decoded into
    /// [`AbandonedCartItem`] — so callers never parse string-encoded payloads.
    /// (The old `name|variant|qty|line_total` / `;;` encoding swapped the
    /// quantity and line-total columns, so emails rendered the qty as the
    /// price and the line total as the qty. Structured rows make that class
    /// of bug impossible.)
    pub async fn find_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<AbandonedCartCandidate>, sqlx::Error> {
        sqlx::query_as::<_, AbandonedCartCandidate>(
            r"SELECT o.id, o.order_number, o.email, o.first_name,
                     o.subtotal, o.shipping_cost, o.total, o.discount_amount,
                     o.secure_token, o.created_at, o.locale,
                     o.display_currency, o.display_total, o.fx_rate_locked,
                     o.abandoned_cart_promo_code_id,
                     COALESCE(
                       (SELECT json_agg(                          json_build_object(
                          'product_name', oi.product_name,
                          'variant_name', oi.variant_name,
                          -- NUMERIC must be cast to text: json_build_object would
                          -- otherwise emit a JSON float, which serde cannot decode
                          -- into rust_decimal (Decimal expects a string/integer).
                          'price', oi.price::text,
                          'quantity', oi.quantity,
                          'line_total', (oi.price * oi.quantity)::text,
                          'image_url', pv.image_url)
                        ORDER BY oi.created_at)
                        FROM order_items oi
                        LEFT JOIN product_variants pv ON pv.id = oi.product_variant_id
                        WHERE oi.order_id = o.id),
                       '[]'::json
                     ) AS items
               FROM orders o
               WHERE o.status = 'pending_payment'
                 AND o.created_at < $1
                 AND o.abandoned_reminder_sent_at IS NULL
                 -- Orders that already have a discount got a deal at checkout;
                 -- a recovery promo cannot stack (UNIQUE(order_id) on usages),
                 -- so don't promise one. `promo_code_id` catches free-shipping
                 -- promos too, which leave `discount_amount` at 0 but still
                 -- occupy the order's single promo slot.
                 AND o.discount_amount = 0
                 AND o.promo_code_id IS NULL
                 -- Customers who reported a wire transfer are waiting on
                 -- manual confirmation — don't nag them.
                 AND o.wire_payment_reported_at IS NULL
                 -- Exclude subscription cycle orders (handled by subscription worker)
                 AND o.order_number NOT LIKE 'KP-SUB-%'
                 -- Exclude Direct Debit orders (charge takes 5 working days)
                 AND o.payment_method != 'gocardless'
                 -- Only the customer's most recent pending order is recoverable:
                 -- older abandoned orders are superseded by newer intent.
                 AND o.id = (SELECT o2.id
                               FROM orders o2
                              WHERE o2.email = o.email
                                AND o2.status = 'pending_payment'
                              ORDER BY o2.created_at DESC
                              LIMIT 1)
                 -- Skip customers who have since completed a purchase.
                 AND NOT EXISTS (SELECT 1 FROM orders o3
                                  WHERE o3.email = o.email
                                    AND o3.status IN ('paid', 'processing', 'shipped', 'delivered')
                                    AND o3.created_at >= o.created_at)
                 -- At most one abandoned-cart reminder per address per 7 days.
                 AND NOT EXISTS (SELECT 1 FROM orders o4
                                  WHERE o4.email = o.email
                                    AND o4.abandoned_reminder_sent_at IS NOT NULL
                                    AND o4.abandoned_reminder_sent_at > NOW() - INTERVAL '7 days')
                 -- Respect one-click marketing opt-out (email level).
                 AND NOT EXISTS (SELECT 1 FROM email_suppressions es WHERE lower(es.email) = lower(o.email))
                 -- Respect account-level marketing preference (registered customers).
                 AND NOT EXISTS (SELECT 1 FROM users u
                                  JOIN notification_preferences np ON np.user_id = u.id
                                 WHERE u.email = o.email AND np.marketing_promotional = false)
               LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    #[allow(clippy::too_many_lines)]
    pub async fn list_abandoned_carts(
        &self,
        cutoff: DateTime<Utc>,
        filters: &AbandonedCartFilters,
    ) -> Result<(Vec<AbandonedCartCandidate>, i64), sqlx::Error> {
        let page = i64::from(filters.page.unwrap_or(1).max(1));
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (page - 1) * limit;
        let search = filters
            .search
            .as_ref()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let exclude_test = filters.exclude_test.unwrap_or(false);

        let search_clause = search
            .as_ref()
            .map(|_| " AND (o.email ILIKE $2 OR o.order_number ILIKE $2) ".to_string())
            .unwrap_or_default();
        let test_clause = if exclude_test {
            ecom_core::tenancy::sql_test_email_exclude("o.email")
        } else {
            String::new()
        };

        let list_sql = format!(
            r"SELECT o.id, o.order_number, o.email, o.first_name,
                     o.subtotal, o.shipping_cost, o.total, o.discount_amount,
                     o.secure_token, o.created_at, o.locale,
                     o.display_currency, o.display_total, o.fx_rate_locked,
                     o.abandoned_cart_promo_code_id,
                     COALESCE(
                       (SELECT json_agg(json_build_object(
                          'product_name', oi.product_name,
                          'variant_name', oi.variant_name,
                          -- NUMERIC must be cast to text: json_build_object would
                          -- otherwise emit a JSON float, which serde cannot decode
                          -- into rust_decimal (Decimal expects a string/integer).
                          'price', oi.price::text,
                          'quantity', oi.quantity,
                          'line_total', (oi.price * oi.quantity)::text,
                          'image_url', pv.image_url)
                        ORDER BY oi.created_at)
                        FROM order_items oi
                        LEFT JOIN product_variants pv ON pv.id = oi.product_variant_id
                        WHERE oi.order_id = o.id),
                       '[]'::json
                     ) AS items
               FROM orders o
               WHERE o.status = 'pending_payment'
                 AND o.created_at < $1
                 AND o.abandoned_reminder_sent_at IS NULL
                 AND o.discount_amount = 0
                 AND o.promo_code_id IS NULL
                 AND o.wire_payment_reported_at IS NULL
                 AND o.order_number NOT LIKE 'KP-SUB-%'
                 AND o.payment_method != 'gocardless'
                 AND o.id = (SELECT o2.id FROM orders o2 WHERE o2.email = o.email AND o2.status = 'pending_payment' ORDER BY o2.created_at DESC LIMIT 1)
                 AND NOT EXISTS (SELECT 1 FROM orders o3 WHERE o3.email = o.email AND o3.status IN ('paid', 'processing', 'shipped', 'delivered') AND o3.created_at >= o.created_at)
                 AND NOT EXISTS (SELECT 1 FROM orders o4 WHERE o4.email = o.email AND o4.abandoned_reminder_sent_at IS NOT NULL AND o4.abandoned_reminder_sent_at > NOW() - INTERVAL '7 days')
                 AND NOT EXISTS (SELECT 1 FROM email_suppressions es WHERE lower(es.email) = lower(o.email))
                 AND NOT EXISTS (SELECT 1 FROM users u JOIN notification_preferences np ON np.user_id = u.id WHERE u.email = o.email AND np.marketing_promotional = false)
                 {search_clause}
                 {test_clause}
               ORDER BY o.created_at DESC
               LIMIT ${} OFFSET ${}",
            if search.is_some() { 3 } else { 2 },
            if search.is_some() { 4 } else { 3 }
        );

        let count_sql = format!(
            r"SELECT COUNT(*) FROM orders o
               WHERE o.status = 'pending_payment'
                 AND o.created_at < $1
                 AND o.abandoned_reminder_sent_at IS NULL
                 AND o.discount_amount = 0
                 AND o.promo_code_id IS NULL
                 AND o.wire_payment_reported_at IS NULL
                 AND o.order_number NOT LIKE 'KP-SUB-%'
                 AND o.payment_method != 'gocardless'
                 AND o.id = (SELECT o2.id FROM orders o2 WHERE o2.email = o.email AND o2.status = 'pending_payment' ORDER BY o2.created_at DESC LIMIT 1)
                 AND NOT EXISTS (SELECT 1 FROM orders o3 WHERE o3.email = o.email AND o3.status IN ('paid', 'processing', 'shipped', 'delivered') AND o3.created_at >= o.created_at)
                 AND NOT EXISTS (SELECT 1 FROM orders o4 WHERE o4.email = o.email AND o4.abandoned_reminder_sent_at IS NOT NULL AND o4.abandoned_reminder_sent_at > NOW() - INTERVAL '7 days')
                 AND NOT EXISTS (SELECT 1 FROM email_suppressions es WHERE lower(es.email) = lower(o.email))
                 AND NOT EXISTS (SELECT 1 FROM users u JOIN notification_preferences np ON np.user_id = u.id WHERE u.email = o.email AND np.marketing_promotional = false)
                 {search_clause}
                 {test_clause}"
        );

        let rows = if let Some(pattern) = search.clone() {
            let like = format!("%{pattern}%");
            sqlx::query_as::<_, AbandonedCartCandidate>(&list_sql)
                .bind(cutoff)
                .bind(like.clone())
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await?
        } else {
            sqlx::query_as::<_, AbandonedCartCandidate>(&list_sql)
                .bind(cutoff)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await?
        };

        let total: (i64,) = if let Some(pattern) = search {
            let like = format!("%{pattern}%");
            sqlx::query_as(&count_sql)
                .bind(cutoff)
                .bind(like)
                .fetch_one(&self.pool)
                .await?
        } else {
            sqlx::query_as(&count_sql)
                .bind(cutoff)
                .fetch_one(&self.pool)
                .await?
        };

        Ok((rows, total.0))
    }

    /// Mark an order's abandoned cart reminder as sent.
    ///
    /// Only marks orders that are still `pending_payment` — a customer who
    /// paid or redeemed while the email was in flight no longer needs the
    /// flag (the candidate query filters by status anyway, so this is purely
    /// semantic, but it keeps the "sent" flag honest).
    pub async fn mark_abandoned_reminder_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE orders SET abandoned_reminder_sent_at = now() WHERE id = $1 AND status = 'pending_payment'",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetch the recovery promo id attached to an order (`None` when the
    /// worker has not minted one yet, or the promo was hard-deleted).
    pub async fn get_abandoned_promo_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT abandoned_cart_promo_code_id FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
    }

    /// Attach a recovery promo to an order. Idempotent: returns `false` when
    /// the order already has a promo attached (a concurrent cycle won the
    /// race — callers should re-read the attached id and use that promo).
    pub async fn attach_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE orders
                 SET abandoned_cart_promo_code_id = $2, updated_at = now()
               WHERE id = $1 AND abandoned_cart_promo_code_id IS NULL",
        )
        .bind(order_id)
        .bind(promo_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Atomically apply a recovery promo to a pending order.
    ///
    /// The single guarded UPDATE re-checks every redeem invariant inside the
    /// transaction (status, no existing discount, promo attached to THIS
    /// order, no crypto payment row whose address-bound amount can't change)
    /// and the usage row is inserted in the same transaction, so the
    /// `promo_code_usages.UNIQUE(order_id)` constraint is the final
    /// concurrency backstop: at most one redemption per order, ever.
    ///
    /// Returns [`RecoveryRedeemOutcome::AlreadyApplied`] when a usage row
    /// already exists (idempotent retry/double-click) and
    /// [`RecoveryRedeemOutcome::RaceRejected`] when the guarded update hit a
    /// state change between the route's pre-checks and this transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn redeem_abandoned_promo(
        &self,
        order_id: Uuid,
        promo_id: Uuid,
        promo_code: &str,
        user_email: &str,
        discount_amount: Decimal,
        new_total: Decimal,
        new_display_total: Decimal,
    ) -> Result<RecoveryRedeemOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        // Already redeemed → idempotent success (double-click, retry).
        let already: (bool,) =
            sqlx::query_as("SELECT EXISTS (SELECT 1 FROM promo_code_usages WHERE order_id = $1)")
                .bind(order_id)
                .fetch_one(&mut *tx)
                .await?;
        if already.0 {
            tx.commit().await?;
            return Ok(RecoveryRedeemOutcome::AlreadyApplied(
                self.find_by_id(order_id)
                    .await?
                    .ok_or_else(|| sqlx::Error::RowNotFound)?,
            ));
        }

        let result = sqlx::query(
            r"UPDATE orders o
                  SET total = $2,
                      discount_amount = $3,
                      promo_code = $4,
                      promo_code_id = $5,
                      display_total = $6,
                      updated_at = now()
                WHERE o.id = $1
                  AND o.status = 'pending_payment'
                  AND o.discount_amount = 0
                  AND o.abandoned_cart_promo_code_id = $5
                  AND NOT EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.id)",
        )
        .bind(order_id)
        .bind(new_total)
        .bind(discount_amount)
        .bind(promo_code)
        .bind(promo_id)
        .bind(new_display_total)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(RecoveryRedeemOutcome::RaceRejected);
        }

        sqlx::query(
            r"INSERT INTO promo_code_usages
                  (promo_code_id, order_id, user_email, discount_applied)
               VALUES ($1, $2, $3, $4)",
        )
        .bind(promo_id)
        .bind(order_id)
        .bind(user_email)
        .bind(discount_amount)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        let order = self
            .find_by_id(order_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        Ok(RecoveryRedeemOutcome::Applied(order))
    }

    // ── Worker methods (called by data_retention) ────────────────────

    /// Anonymize PII on orders older than 6 years (preserves financial records).
    ///
    /// 6 years aligns with UK HMRC record-keeping obligations (VAT Act 1994,
    /// Sch. 11 para 6) — the lawful basis cited in the privacy policy. The
    /// historic 2-year window destroyed records the law requires keeping.
    /// Returns the count affected.
    pub async fn anonymize_old_orders(&self) -> Result<u64, sqlx::Error> {
        // Zero-knowledge PII de-identification:
        // - Email is SHA-256 hashed (enables analytics to track repeat customers
        //   without revealing identity)
        // - All other PII fields are nulled irreversibly
        // - Order financial data (totals, status, items) is retained for tax/audit
        let result = sqlx::query(
            r"UPDATE orders SET
                email = 'sha256:' || encode(digest(coalesce(email, ''), 'sha256'), 'hex'),
                first_name = NULL,
                last_name = NULL,
                phone = NULL,
                notes = NULL,
                shipping_address = NULL,
                billing_address = NULL,
                anonymized_at = now()
             WHERE anonymized_at IS NULL
             AND created_at < now() - INTERVAL '6 years'
             AND email NOT LIKE 'sha256:%'
             AND email NOT LIKE '%@anonymized.local'
             AND email NOT LIKE 'sha256:%'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    // ── Worker methods (called by capi_worker) ───────────────────────

    /// Find orders marked as `paid` within the last `since_mins` minutes that
    /// have not yet been sent to the Conversions API (`capi_sent_at IS NULL`).
    pub async fn find_recently_paid_unsent(
        &self,
        since_mins: i64,
    ) -> Result<Vec<OrderRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderRow>(
            r"SELECT id, order_number, email, user_id, first_name, last_name, phone, notes,
                      gift_wrap, gift_message,
                      subtotal, shipping_cost, total, insurance_enabled, insurance_fee, wire_payment_reported_at, status::text, secure_token,
                      shipping_address, billing_address, payment_method, created_at, updated_at,
                     invoice_number, invoice_sent_at, shipping_email_sent_at, delivered_email_sent_at, locale,
                     display_currency, display_total, fx_rate_locked, fx_rate_locked_at,
                     fx_rate_source, fx_rate_lock_expires_at, discount_amount, promo_code, credit_applied,
                     fulfilment_method, vendor_id, locker_site_id, scheduled_for, scheduled_release_notified_at, tip_amount, delivery_address
               FROM orders
               WHERE status = 'paid'::order_status
                 AND capi_sent_at IS NULL
                 -- PECR/GDPR: conversion uploads only for orders with
                 -- captured marketing consent. No consent, no upload.
                 AND consent_ads = true
                 AND updated_at >= now() - ($1 || ' minutes')::interval
               ORDER BY updated_at ASC
               LIMIT 200",
        )
        .bind(since_mins)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark an order as sent to the Conversions API.
    pub async fn mark_capi_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE orders SET capi_sent_at = now() WHERE id = $1")
            .bind(order_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ── Worker methods (called by reorder_reminder) ──────────────────

    /// Find customers who are due for a reorder reminder.
    ///
    /// Groups order items by customer email + product variant, keeping only
    /// customers with >= 2 orders of the same variant. Calculates the median
    /// days between their orders, and returns candidates where the current
    /// time is >= `last_order_date + median_days * 0.75`. At most one reminder
    /// is sent per cycle (deduplicated via the `reorder_reminders` table).
    pub async fn find_reorder_candidates(&self) -> Result<Vec<ReorderCandidate>, sqlx::Error> {
        sqlx::query_as::<_, ReorderCandidate>(
            r"WITH order_dates AS (
                 SELECT DISTINCT
                   o.email,
                   o.first_name,
                   oi.product_variant_id,
                   oi.product_name,
                   oi.variant_name,
                   p.slug AS product_slug,
                   o.created_at AS order_date
                 FROM order_items oi
                 JOIN orders o ON o.id = oi.order_id
                 -- Never remind for discontinued products: excluding them here
                 -- keeps them out of the reorder-cycle history entirely.
                 JOIN product_variants pv ON pv.id = oi.product_variant_id
                                            AND pv.is_active
                 JOIN products p ON p.id = pv.product_id
                  -- Only successfully paid orders count as purchase history:
                  -- pending/abandoned orders must not create a fake reorder cycle.
                  WHERE o.status IN ('paid', 'processing', 'shipped', 'delivered')
                    AND o.email NOT LIKE '%@anonymized.local'
                    AND o.email NOT LIKE 'sha256:%'
                    -- Respect one-click marketing opt-out (email level).
                    AND NOT EXISTS (SELECT 1 FROM email_suppressions es WHERE lower(es.email) = lower(o.email))
                    -- Respect account-level reorder preference (registered customers).
                    AND NOT EXISTS (SELECT 1 FROM users u
                                    JOIN notification_preferences np ON np.user_id = u.id
                                   WHERE u.email = o.email AND np.reorder_reminders = false)
               ),
               gaps AS (
                 SELECT
                   email, first_name, product_variant_id, product_name,
                   variant_name, product_slug, order_date,
                   EXTRACT(EPOCH FROM (order_date - LAG(order_date) OVER w)) / 86400.0 AS gap_days
                 FROM order_dates
                 WINDOW w AS (PARTITION BY email, product_variant_id ORDER BY order_date)
               ),
               agg AS (
                 SELECT
                   email, first_name, product_variant_id, product_name,
                   variant_name, product_slug,
                   COUNT(order_date) AS order_count,
                   MAX(order_date) AS last_order_date,
                   percentile_cont(0.5) WITHIN GROUP (ORDER BY gap_days) AS median_days
                 FROM gaps
                 GROUP BY email, first_name, product_variant_id, product_name,
                          variant_name, product_slug
                 HAVING COUNT(order_date) >= 2
               )
               SELECT
                 agg.email, agg.first_name, agg.product_variant_id, agg.product_name,
                 agg.variant_name, agg.product_slug, agg.last_order_date,
                 COALESCE(agg.median_days, 0)::float8 AS median_cycle_days,
                 -- Locale + display currency from the customer's most recent
                 -- order (one LATERAL instead of three correlated subqueries),
                 -- so every row of one digest renders in one currency.
                 mo.locale, mo.display_currency, mo.fx_rate_locked,
                 pv.image_url, pv.price AS price_gbp
               FROM agg
               JOIN product_variants pv ON pv.id = agg.product_variant_id
               CROSS JOIN LATERAL (
                 SELECT o2.locale,
                        COALESCE(o2.display_currency, 'GBP') AS display_currency,
                        COALESCE(o2.fx_rate_locked, 1.0) AS fx_rate_locked
                 FROM orders o2
                 WHERE o2.email = agg.email
                 ORDER BY o2.created_at DESC
                 LIMIT 1
               ) mo
               WHERE agg.median_days IS NOT NULL
                 AND agg.median_days > 0
                 -- Current stock, not history: a product can be restocked or
                 -- sell out without rewriting the customer's order history.
                 AND pv.stock > 0
                 AND now() >= agg.last_order_date + (agg.median_days * 0.75 * INTERVAL '1 day')
                 AND NOT EXISTS (
                   SELECT 1 FROM reorder_reminders rr
                   WHERE rr.email = agg.email
                     AND rr.product_variant_id = agg.product_variant_id
                     AND rr.created_at >= agg.last_order_date
                 )
                 -- Cooldown gate: at most one digest per customer while an
                 -- unexpired loyalty code exists (one email per promo window).
                 -- The row is written only after a successful send, so a
                 -- failed send retries cleanly next cycle.
                 AND NOT EXISTS (
                   SELECT 1 FROM reorder_loyalty_codes rlc
                   JOIN promo_codes pc ON pc.id = rlc.promo_code_id
                   WHERE rlc.email = agg.email
                     AND pc.valid_until > now()
                 )
               ORDER BY agg.last_order_date DESC
               LIMIT 100",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Anchor a minted loyalty promo to a customer's email after a successful
    /// reorder digest send. One row per email: the candidate query gates a
    /// new digest until the promo expires, and a fresh code replaces the old
    /// row once it does.
    pub async fn upsert_reorder_loyalty_code(
        &self,
        email: &str,
        promo_code_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO reorder_loyalty_codes (email, promo_code_id)
               VALUES ($1, $2)
               ON CONFLICT (email) DO UPDATE
                 SET promo_code_id = EXCLUDED.promo_code_id, created_at = now()",
        )
        .bind(email)
        .bind(promo_code_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that a reorder reminder was sent for an email + variant pair,
    /// so the worker does not send a duplicate for the same reorder cycle.
    pub async fn mark_reorder_sent(
        &self,
        email: &str,
        product_variant_id: Uuid,
        last_order_date: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO reorder_reminders (email, product_variant_id, last_order_date)
               VALUES ($1, $2, $3)",
        )
        .bind(email)
        .bind(product_variant_id)
        .bind(last_order_date)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ── Invoice methods (branded invoice system) ─────────────────────

    /// Derive the human-readable invoice number for an order from its order
    /// number, mirroring the order number 1:1 with the `KP-` prefix replaced
    /// by `INV-` (e.g. `KP-20260812-0042` -> `INV-20260812-0042`).
    ///
    /// Any order number that does not start with `KP-` is unconditionally
    /// prefixed with `INV-`, so the invoice is always namespaced under the
    /// `INV-` namespace regardless of future order-number format changes.
    /// Subscription orders (`KP-SUB-...`) become `INV-SUB-...`.
    ///
    /// Pure, no DB access; safe to call without an open connection.
    pub fn invoice_number_for_order_number(order_number: &str) -> String {
        format!(
            "INV-{}",
            order_number.strip_prefix("KP-").unwrap_or(order_number)
        )
    }

    /// Persist the allocated invoice number and mark the invoice as sent.
    pub async fn mark_invoice_sent(
        &self,
        order_id: Uuid,
        invoice_number: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE orders
                 SET invoice_number = $2,
                     invoice_sent_at = now(),
                     invoice_claimed_at = NULL,
                     updated_at = now()
               WHERE id = $1",
        )
        .bind(order_id)
        .bind(invoice_number)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically claim invoice delivery for an order.
    ///
    /// Claims are leased for ten minutes so a crashed sender can be retried.
    /// Returns `true` only for the caller that acquired the claim.
    pub async fn claim_invoice_delivery(&self, order_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE orders
                  SET invoice_claimed_at = now(), updated_at = now()
                WHERE id = $1
                  AND invoice_number IS NULL
                  AND (invoice_claimed_at IS NULL
                       OR invoice_claimed_at < now() - INTERVAL '10 minutes')",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Clear a failed invoice-delivery claim so the order can be retried.
    pub async fn clear_invoice_delivery_claim(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE orders SET invoice_claimed_at = NULL, updated_at = now() WHERE id = $1 AND invoice_number IS NULL",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that the "order shipped" email was manually sent.
    pub async fn mark_shipping_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE orders SET shipping_email_sent_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record that the "order delivered" email was manually sent.
    pub async fn mark_delivered_email_sent(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE orders SET delivered_email_sent_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Return the invoice number for an order, if one has been allocated.
    ///
    /// Returns `None` both when the order does not exist and when the order
    /// has not yet been invoiced (`invoice_number IS NULL`).
    pub async fn invoice_number_for(&self, order_id: Uuid) -> Result<Option<String>, sqlx::Error> {
        // `query_scalar::<String>` cannot decode a NULL column — and
        // `invoice_number` is NULL for every uninvoiced order. Decoding as
        // `Option<String>` maps NULL to `Some(None)` (row found, value NULL),
        // which `fetch_optional` then flattens to `None`. Without this the
        // idempotency guard crashed on the first uninvoiced order and no
        // invoice email (or PDF) was ever sent.
        sqlx::query_scalar::<_, Option<String>>("SELECT invoice_number FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
            .map(Option::flatten)
    }

    /// Find orders that have been paid but not yet invoiced, older than
    /// `grace_hours` (the send path's own retries get that window before
    /// the sweeper treats the invoice as lost).
    ///
    /// Returns `(id, order_number, email, first_name, locale)` for each candidate.
    /// The locale is used by the invoice sender to render the email in the
    /// customer's language.
    pub async fn find_paid_uninvoiced(
        &self,
        limit: i64,
        grace_hours: i64,
    ) -> Result<Vec<(Uuid, String, String, String, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, String, String, String)>(
            r"SELECT id, order_number, email, user_id, first_name, locale
                FROM orders
               WHERE status = 'paid'::order_status
                 AND invoice_sent_at IS NULL
                 AND updated_at < now() - make_interval(hours => $2)
               ORDER BY updated_at ASC
               LIMIT $1",
        )
        .bind(limit)
        .bind(grace_hours)
        .fetch_all(&self.pool)
        .await
    }

    /// Look up the most recent order's locale for a given email address.
    ///
    /// Used by the subscription worker + customer-facing routes that need a
    /// locale to localize lifecycle emails (pause, cancel, subscription
    /// invoice) where the route has only an email, not an `OrderRow` in
    /// hand. Returns `None` if the customer has no prior orders.
    pub async fn find_locale_by_email(&self, email: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar::<_, String>(
            r"SELECT locale
                FROM orders
               WHERE email = $1
               ORDER BY created_at DESC
               LIMIT 1",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await
    }

    /// Link historical guest orders to a freshly-registered account.
    ///
    /// Guest checkout leaves `orders.user_id` NULL; when the customer later
    /// registers with the same email, those orders belong to the account —
    /// order history, loyalty, and crypto cashback all key off `user_id`.
    /// Case-insensitive match on the order email; only claims rows that are
    /// still unclaimed. Returns the number of orders linked.
    pub async fn link_guest_orders(&self, email: &str, user_id: Uuid) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE orders SET user_id = $1, updated_at = now()
               WHERE lower(email) = lower($2) AND user_id IS NULL",
        )
        .bind(user_id)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Paid crypto orders for a user that have NOT yet been credited the
    /// 10% cashback (no `crypto_cashback_10pct` ledger row for the order).
    /// Used for retroactive cashback after guest orders are linked at
    /// registration. Returns `(order_id, order_number, total)`.
    pub async fn paid_crypto_orders_without_cashback(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal)>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT o.id, o.order_number, o.total
                 FROM orders o
                WHERE o.user_id = $1
                  AND o.payment_method = 'crypto'
                  AND o.status IN ('paid', 'processing', 'shipped', 'delivered')
                  AND NOT EXISTS (
                      SELECT 1 FROM store_credit_transactions t
                       WHERE t.order_id = o.id AND t.reason = 'crypto_cashback_10pct'
                  )",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }
}

/// A pending order the abandoned-cart worker may email, with its line items
/// decoded from a JSON column. Returned by [`OrderRepo::find_abandoned_carts`].
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AbandonedCartCandidate {
    pub id: Uuid,
    pub order_number: String,
    pub email: String,
    pub first_name: String,
    /// Subtotal in GBP — the base for the percentage discount.
    pub subtotal: rust_decimal::Decimal,
    pub shipping_cost: rust_decimal::Decimal,
    pub total: rust_decimal::Decimal,
    /// Orders with an existing discount are excluded upstream, but the field
    /// is carried so the worker can re-check before minting.
    pub discount_amount: rust_decimal::Decimal,
    pub secure_token: Uuid,
    pub created_at: DateTime<Utc>,
    /// Customer's email locale (used for the per-customer email render).
    pub locale: String,
    pub display_currency: String,
    pub display_total: rust_decimal::Decimal,
    pub fx_rate_locked: rust_decimal::Decimal,
    /// Recovery promo already attached to this order (reused across cycles).
    pub abandoned_cart_promo_code_id: Option<Uuid>,
    /// Line items, decoded from the JSON-aggregated `items` column.
    pub items: sqlx::types::Json<Vec<AbandonedCartItem>>,
}

/// A single line item of an abandoned cart.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AbandonedCartItem {
    pub product_name: String,
    pub variant_name: String,
    pub price: rust_decimal::Decimal,
    pub quantity: i32,
    pub line_total: rust_decimal::Decimal,
    /// Product variant image URL (empty when the variant has no image).
    #[serde(default)]
    pub image_url: Option<String>,
}

/// Outcome of [`OrderRepo::redeem_abandoned_promo`].
#[derive(Debug)]
pub enum RecoveryRedeemOutcome {
    /// The promo was applied in this call; carries the updated order.
    Applied(OrderRow),
    /// A usage row already existed — redemption was idempotent; carries the
    /// current (discounted) order.
    AlreadyApplied(OrderRow),
    /// The guarded UPDATE matched zero rows because the order state changed
    /// between pre-check and transaction (paid, discounted, payment row
    /// created). Caller should return 409.
    RaceRejected,
}

/// A customer due for a reorder reminder, returned by [`OrderRepo::find_reorder_candidates`].
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ReorderCandidate {
    /// Customer email.
    pub email: String,
    /// Customer first name.
    pub first_name: String,
    /// Product variant id.
    pub product_variant_id: Uuid,
    /// Product display name.
    pub product_name: String,
    /// Variant display name.
    pub variant_name: String,
    /// Product slug (for building a reorder link).
    pub product_slug: String,
    /// Date of the customer's most recent order of this variant.
    pub last_order_date: DateTime<Utc>,
    /// Median days between this customer's orders of this variant.
    pub median_cycle_days: f64,
    /// Locale of the customer's most recent order — used to render the
    /// reminder email in their language.
    pub locale: String,
    /// Display currency of the customer's most recent order (all rows of one
    /// digest share it, so the email renders in a single currency).
    pub display_currency: String,
    /// GBP→display FX rate locked on the customer's most recent order.
    pub fx_rate_locked: rust_decimal::Decimal,
    /// Current product-variant price in GBP (converted to the display
    /// currency by the worker for the email).
    pub price_gbp: rust_decimal::Decimal,
    /// Variant image URL (`None` = the template renders an initial-letter
    /// placeholder instead).
    pub image_url: Option<String>,
}

// ── Typed accessor methods (Phase 1 of newtype migration) ─────────
// These provide type-safe access to entity IDs without changing
// the struct fields (which would cascade through 28+ files).
// New code should use these instead of raw .id access.

use ecom_core::ids::{OrderId, UserId};

impl OrderRow {
    /// Type-safe order ID accessor.
    #[must_use]
    pub const fn typed_id(&self) -> OrderId {
        OrderId::from_uuid(self.id)
    }

    /// Type-safe user ID accessor (if order belongs to a user).
    #[must_use]
    pub const fn typed_user_id(&self) -> Option<UserId> {
        // user_id field doesn't exist on OrderRow yet — would need migration
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoice_number_mirrors_order_number_for_kp_prefix() {
        assert_eq!(
            OrderRepo::invoice_number_for_order_number("KP-20260812-0042"),
            "INV-20260812-0042"
        );
    }

    #[test]
    fn invoice_number_preserves_subscription_prefix() {
        assert_eq!(
            OrderRepo::invoice_number_for_order_number("KP-SUB-202608-001"),
            "INV-SUB-202608-001"
        );
    }

    #[test]
    fn invoice_number_force_prepends_inv_when_no_kp_prefix() {
        // Defensive: any non-KP order number is unconditionally namespaced
        // under INV-, so the invoice always carries the INV- prefix.
        assert_eq!(
            OrderRepo::invoice_number_for_order_number("OTHER-001"),
            "INV-OTHER-001"
        );
    }

    #[test]
    fn invoice_number_handles_empty_string() {
        // Edge case: empty order number still gets the INV- prefix.
        assert_eq!(OrderRepo::invoice_number_for_order_number(""), "INV-");
    }
}

// ── Historical order import (migration tooling; G-AGENCY-01) ────────────
//
// The checkout path (`create_with_input`) is wired to live behaviour:
// payment intents, emails, FX locks, consent capture, stock effects.
// History import must not fake any of that, so it gets its own narrow
// insert path: explicit timestamps, kernel-enum status mapping done by
// the caller, no payment rows, no emails, no stock/batch side effects.

/// One historical order line item, resolved by SKU at import time.
#[derive(Debug, Clone)]
pub struct HistoricalOrderItem<'a> {
    pub sku: &'a str,
    pub name: &'a str,
    pub price: Decimal,
    pub quantity: i32,
}

/// Input for importing one historical order.
#[derive(Debug)]
pub struct CreateHistoricalOrder<'a> {
    pub order_number: &'a str,
    pub email: &'a str,
    pub first_name: &'a str,
    pub last_name: &'a str,
    pub subtotal: Decimal,
    pub shipping_cost: Decimal,
    pub total: Decimal,
    pub discount_amount: Decimal,
    /// Kernel `order_status` enum value as text (validated by the cast;
    /// callers map platform statuses to the kernel set).
    pub status: &'a str,
    pub payment_method: &'a str,
    /// Historical placement time (the platform's original order date).
    pub created_at: DateTime<Utc>,
    pub tracking_number: Option<&'a str>,
    /// Presentment currency of the migrated order (ISO 4217, e.g.
    /// "GBP", "EUR"). G-AGENCY-01: defaults to GBP at the call site
    /// when the source platform omits it; never assumed — migrated
    /// multi-currency history must keep its original currency.
    pub display_currency: &'a str,
    pub items: &'a [HistoricalOrderItem<'a>],
}

/// Result of one historical-order import.
#[derive(Debug)]
pub struct HistoricalOrderOutcome {
    pub order_id: Uuid,
    pub items_inserted: u32,
    pub items_skipped_no_sku: u32,
    /// The SKUs that did not resolve (evidence for the import report).
    pub skipped_skus: Vec<String>,
}

impl OrderRepo {
    /// Insert one historical order with explicit placement time.
    ///
    /// Links `user_id` when the email matches an existing account.
    /// Every item's SKU must resolve to an existing `product_variants`
    /// row; unmatched SKUs are reported in the outcome and the item is
    /// skipped (order is still inserted). An order whose items all fail
    /// to resolve is not inserted.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error` (including unique violations on
    /// `order_number`, which callers use to skip already-imported
    /// orders).
    pub async fn create_historical(
        &self,
        input: CreateHistoricalOrder<'_>,
    ) -> Result<HistoricalOrderOutcome, sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        let user_id: Option<Uuid> =
            sqlx::query_as("SELECT id FROM users WHERE LOWER(email) = LOWER($1)")
                .bind(input.email)
                .fetch_optional(&mut *tx)
                .await?
                .map(|(id,)| id);

        let (order_id,): (Uuid,) = sqlx::query_as(
            r"INSERT INTO orders (order_number, email, first_name, last_name,
                                   subtotal, shipping_cost, total, status,
                                   payment_method, created_at, updated_at,
                                   tracking_number, user_id,
                                   display_currency, display_total,
                                   discount_amount, fulfilment_method)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8::order_status, $9,
                       $10, $10, $11, $12, $13, $7, $14, 'shipment')
               RETURNING id",
        )
        .bind(input.order_number)
        .bind(input.email)
        .bind(input.first_name)
        .bind(input.last_name)
        .bind(input.subtotal)
        .bind(input.shipping_cost)
        .bind(input.total)
        .bind(input.status)
        .bind(input.payment_method)
        .bind(input.created_at)
        .bind(input.tracking_number)
        .bind(user_id)
        .bind(input.display_currency)
        .bind(input.discount_amount)
        .fetch_one(&mut *tx)
        .await?;

        let mut inserted: u32 = 0;
        let mut skipped: u32 = 0;
        let mut skipped_skus: Vec<String> = Vec::new();
        for item in input.items {
            let variant: Option<(Uuid, String)> = sqlx::query_as(
                r"SELECT v.id, p.name FROM product_variants v
                    JOIN products p ON p.id = v.product_id
                   WHERE v.sku = $1",
            )
            .bind(item.sku)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((variant_id, product_name)) = variant else {
                skipped += 1;
                skipped_skus.push(item.sku.to_string());
                continue;
            };
            sqlx::query(
                r"INSERT INTO order_items (order_id, product_variant_id,
                                           product_name, variant_name,
                                           price, quantity, created_at)
                   VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(order_id)
            .bind(variant_id)
            .bind(&product_name)
            .bind(item.name)
            .bind(item.price)
            .bind(item.quantity)
            .bind(input.created_at)
            .execute(&mut *tx)
            .await?;
            inserted += 1;
        }

        if inserted == 0 {
            tx.rollback().await?;
            return Ok(HistoricalOrderOutcome {
                order_id,
                items_inserted: 0,
                items_skipped_no_sku: skipped,
                skipped_skus,
            });
        }

        tx.commit().await?;
        Ok(HistoricalOrderOutcome {
            order_id,
            items_inserted: inserted,
            items_skipped_no_sku: skipped,
            skipped_skus,
        })
    }
}
