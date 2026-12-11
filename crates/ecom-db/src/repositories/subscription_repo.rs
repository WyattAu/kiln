use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SubscriptionRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub variant_id: Uuid,
    pub quantity: i32,
    pub cadence_days: i32,
    pub status: String,
    pub price_locked: Decimal,
    pub currency: String,
    pub next_cycle_at: DateTime<Utc>,
    pub paused_until: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub gocardless_mandate_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SubscriptionCycleRow {
    pub id: Uuid,
    pub subscription_id: Uuid,
    pub cycle_number: i32,
    pub order_id: Option<Uuid>,
    pub invoice_sent_at: Option<DateTime<Utc>>,
    pub paid_at: Option<DateTime<Utc>>,
    pub failed_at: Option<DateTime<Utc>>,
    pub retry_count: i32,
}

#[derive(Debug, Deserialize)]
pub struct SubscriptionFilters {
    pub status: Option<String>,
    pub user_id: Option<Uuid>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// A pending-payment order awaiting `GoCardless` mandate/payment setup.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PendingOrderPayment {
    /// Order UUID.
    pub id: Uuid,
    /// Human-readable order number.
    pub order_number: String,
    /// Order total.
    pub total: Decimal,
}

/// Latest `GoCardless` payment status for an order.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct GoCardlessPaymentStatus {
    /// Payment status string from `GoCardless`.
    pub status: String,
    /// Payment amount.
    pub amount: Decimal,
    /// Expected charge date.
    pub charge_date: Option<NaiveDate>,
    /// When the payment was confirmed paid.
    pub paid_at: Option<DateTime<Utc>>,
}

/// Order details needed to render a payment notification email.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrderEmailInfo {
    /// Human-readable order number.
    pub order_number: String,
    /// Customer email.
    pub email: String,
    /// Customer first name.
    pub first_name: String,
    /// Order total.
    pub total: Decimal,
    /// Shipping cost.
    pub shipping_cost: Decimal,
    /// Discount applied from a promo code (0 when none).
    pub discount_amount: Decimal,
    /// The promo code text (e.g. `"SAVE10"`), if one was applied.
    pub promo_code: Option<String>,
    /// Secure token for the public order lookup URL.
    pub secure_token: String,
    /// Order creation timestamp.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// Shipping address JSON.
    pub shipping_address: Option<serde_json::Value>,
    /// Payment method identifier.
    pub payment_method: String,
}

#[derive(Clone)]
pub struct SubscriptionRepo {
    pool: PgPool,
}

impl SubscriptionRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a new subscription for a user.
    ///
    /// Locks the current variant price at subscription creation time.
    pub async fn create(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
        quantity: i32,
        cadence_days: i32,
    ) -> Result<SubscriptionRow, sqlx::Error> {
        let next_cycle = chrono::Utc::now() + chrono::Duration::days(i64::from(cadence_days));

        sqlx::query_as::<_, SubscriptionRow>(
            r"INSERT INTO subscriptions
                 (user_id, variant_id, quantity, cadence_days, status,
                  price_locked, currency, next_cycle_at)
               SELECT $1, $2, $3, $4, 'active'::subscription_status,
                      pv.price, 'GBP', $5
               FROM product_variants pv
               WHERE pv.id = $2
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(user_id)
        .bind(variant_id)
        .bind(quantity)
        .bind(cadence_days)
        .bind(next_cycle)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn list(
        &self,
        filters: &SubscriptionFilters,
    ) -> Result<(Vec<SubscriptionRow>, i64), sqlx::Error> {
        let page = i64::from(filters.page.unwrap_or(1).max(1));
        let limit = i64::from(filters.per_page.unwrap_or(20).clamp(1, 100));
        let offset = (page - 1) * limit;

        let rows = sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions
               ORDER BY created_at DESC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM subscriptions")
            .fetch_one(&self.pool)
            .await?;
        Ok((rows, count.0))
    }

    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<SubscriptionRow>, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn get_cycles(
        &self,
        subscription_id: Uuid,
    ) -> Result<Vec<SubscriptionCycleRow>, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionCycleRow>(
            r"SELECT id, subscription_id, cycle_number, order_id,
                     invoice_sent_at, paid_at, failed_at, retry_count
               FROM subscription_cycles
               WHERE subscription_id = $1
               ORDER BY cycle_number DESC",
        )
        .bind(subscription_id)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions SET status = $2::subscription_status
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn pause(
        &self,
        id: Uuid,
        paused_until: DateTime<Utc>,
    ) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET status = 'paused'::subscription_status, paused_until = $2
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .bind(paused_until)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn cancel(&self, id: Uuid) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET status = 'cancelled'::subscription_status, cancelled_at = NOW()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Set the `GoCardless` mandate ID on a subscription for recurring billing.
    pub async fn set_mandate_id(&self, id: Uuid, mandate_id: String) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE subscriptions SET gocardless_mandate_id = $1 WHERE id = $2")
            .bind(mandate_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Clear the `GoCardless` mandate ID and mark subscriptions `past_due`
    /// (e.g. when the mandate is cancelled at `GoCardless`).
    pub async fn clear_mandate_id(&self, mandate_id: &str) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE subscriptions
             SET gocardless_mandate_id = NULL,
                 status = CASE WHEN status = 'active' THEN 'past_due'::subscription_status ELSE status END,
                 updated_at = now()
             WHERE gocardless_mandate_id = $1 AND status IN ('active', 'past_due')",
        )
        .bind(mandate_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Update subscription details (quantity, cadence, price override).
    /// Only applies to existing subscriptions. Caller is responsible for
    /// validating constraints (quantity >= 1, cadence 7-365).
    pub async fn update_details(
        &self,
        id: Uuid,
        quantity: i32,
        cadence_days: i32,
        price_locked: rust_decimal::Decimal,
    ) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET quantity = $2, cadence_days = $3, price_locked = $4,
                   updated_at = now()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .bind(quantity)
        .bind(cadence_days)
        .bind(price_locked)
        .fetch_one(&self.pool)
        .await
    }

    /// Force-trigger the next billing cycle immediately (admin override).
    /// Sets `next_cycle_at` to now so the worker picks it up on the next tick.
    pub async fn trigger_billing(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE subscriptions SET next_cycle_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// List subscriptions for a specific user (paginated).
    pub async fn list_by_user_id(
        &self,
        user_id: Uuid,
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<SubscriptionRow>, i64), sqlx::Error> {
        let page = i64::from(page.max(1));
        let limit = i64::from(per_page.clamp(1, 100));
        let offset = (page - 1) * limit;

        let rows = sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions
               WHERE user_id = $1
               ORDER BY created_at DESC
               LIMIT $2 OFFSET $3",
        )
        .bind(user_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM subscriptions WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?;
        Ok((rows, count.0))
    }

    // ── Worker methods (called by subscription_worker) ────────────────

    /// Find active subscriptions due for billing (`next_cycle_at` <= now).
    pub async fn find_due_for_billing(
        &self,
        limit: i64,
    ) -> Result<Vec<SubscriptionRow>, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions
               WHERE status = 'active'::subscription_status
                 AND next_cycle_at <= now()
               ORDER BY next_cycle_at ASC
               LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Find subscriptions past due (status = `past_due`) for dunning.
    pub async fn find_past_due(&self, limit: i64) -> Result<Vec<SubscriptionRow>, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions
               WHERE status = 'past_due'::subscription_status
               ORDER BY next_cycle_at ASC
               LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Find paused subscriptions that should resume (`paused_until` <= now).
    pub async fn find_resumable(&self, limit: i64) -> Result<Vec<SubscriptionRow>, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"SELECT id, user_id, variant_id, quantity, cadence_days,
                     status::text, price_locked, currency, next_cycle_at,
                     paused_until, created_at, cancelled_at, gocardless_mandate_id
               FROM subscriptions
               WHERE status = 'paused'::subscription_status
                 AND paused_until IS NOT NULL
                 AND paused_until <= now()
               ORDER BY paused_until ASC
               LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Get or create a subscription cycle record.
    ///
    /// The unique `(subscription_id, cycle_number)` index makes this safe when
    /// two worker instances race. The existing row is returned on conflict.
    pub async fn create_cycle(
        &self,
        subscription_id: Uuid,
        cycle_number: i32,
    ) -> Result<SubscriptionCycleRow, sqlx::Error> {
        let inserted = sqlx::query_as::<_, SubscriptionCycleRow>(
            r"INSERT INTO subscription_cycles (subscription_id, cycle_number)
               VALUES ($1, $2)
               ON CONFLICT (subscription_id, cycle_number) DO NOTHING
               RETURNING id, subscription_id, cycle_number, order_id,
                         invoice_sent_at, paid_at, failed_at, retry_count",
        )
        .bind(subscription_id)
        .bind(cycle_number)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = inserted {
            return Ok(row);
        }

        sqlx::query_as::<_, SubscriptionCycleRow>(
            r"SELECT id, subscription_id, cycle_number, order_id,
                     invoice_sent_at, paid_at, failed_at, retry_count
                FROM subscription_cycles
               WHERE subscription_id = $1 AND cycle_number = $2",
        )
        .bind(subscription_id)
        .bind(cycle_number)
        .fetch_one(&self.pool)
        .await
    }

    /// Get the next cycle number for a subscription.
    pub async fn next_cycle_number(&self, subscription_id: Uuid) -> Result<i32, sqlx::Error> {
        let row: (Option<i32>,) = sqlx::query_as(
            r"SELECT MAX(cycle_number) FROM subscription_cycles
               WHERE subscription_id = $1",
        )
        .bind(subscription_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.0.unwrap_or(0) + 1)
    }

    /// Mark a cycle as paid and link it to an order.
    pub async fn mark_cycle_paid(
        &self,
        cycle_id: Uuid,
        order_id: Uuid,
    ) -> Result<SubscriptionCycleRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionCycleRow>(
            r"UPDATE subscription_cycles
               SET paid_at = now(), order_id = $2, processing_claimed_at = NULL
               WHERE id = $1
               RETURNING id, subscription_id, cycle_number, order_id,
                         invoice_sent_at, paid_at, failed_at, retry_count",
        )
        .bind(cycle_id)
        .bind(order_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Claim a cycle for billing side effects.
    ///
    /// Returns `true` for only one concurrent worker. A ten-minute lease lets
    /// a crashed worker be retried without permanently blocking the cycle.
    pub async fn claim_cycle_for_billing(&self, cycle_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE subscription_cycles
                  SET processing_claimed_at = now()
                WHERE id = $1
                  AND order_id IS NULL
                  AND (processing_claimed_at IS NULL
                       OR processing_claimed_at < now() - INTERVAL '10 minutes')",
        )
        .bind(cycle_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Release a failed cycle claim so it can be retried.
    pub async fn clear_cycle_billing_claim(&self, cycle_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE subscription_cycles SET processing_claimed_at = NULL WHERE id = $1 AND order_id IS NULL",
        )
        .bind(cycle_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark a cycle as failed.
    pub async fn mark_cycle_failed(
        &self,
        cycle_id: Uuid,
    ) -> Result<SubscriptionCycleRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionCycleRow>(
            r"UPDATE subscription_cycles
               SET failed_at = now(), retry_count = retry_count + 1
               WHERE id = $1
               RETURNING id, subscription_id, cycle_number, order_id,
                         invoice_sent_at, paid_at, failed_at, retry_count",
        )
        .bind(cycle_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Advance the `next_cycle_at` for a subscription after successful billing.
    pub async fn advance_next_cycle(&self, id: Uuid) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET next_cycle_at = next_cycle_at + (cadence_days || ' days')::interval,
                   updated_at = now()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Mark a subscription as `past_due` (for dunning).
    pub async fn mark_past_due(&self, id: Uuid) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET status = 'past_due'::subscription_status, updated_at = now()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Mark a subscription as expired (after max dunning retries).
    pub async fn mark_expired(&self, id: Uuid) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET status = 'expired'::subscription_status, cancelled_at = now(), updated_at = now()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    /// Resume a paused subscription (reactivate).
    pub async fn resume(&self, id: Uuid) -> Result<SubscriptionRow, sqlx::Error> {
        sqlx::query_as::<_, SubscriptionRow>(
            r"UPDATE subscriptions
               SET status = 'active'::subscription_status, paused_until = NULL, updated_at = now()
               WHERE id = $1
               RETURNING id, user_id, variant_id, quantity, cadence_days,
                         status::text, price_locked, currency, next_cycle_at,
                         paused_until, created_at, cancelled_at, gocardless_mandate_id",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    // ── Subscription setup helpers (customer-facing) ──────────────────

    /// Check if a product variant exists and is active.
    pub async fn variant_exists_and_active(&self, variant_id: Uuid) -> Result<bool, sqlx::Error> {
        let row: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM product_variants WHERE id = $1 AND is_active = true")
                .bind(variant_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.is_some())
    }

    /// Check if a user already has an active subscription for a variant.
    pub async fn has_active_subscription(
        &self,
        user_id: Uuid,
        variant_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(Uuid,)> = sqlx::query_as(
            "SELECT id FROM subscriptions WHERE user_id = $1 AND variant_id = $2 AND status = 'active'",
        )
        .bind(user_id)
        .bind(variant_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    /// Fetch the product name and variant name for a subscription via its
    /// `variant_id`.
    pub async fn get_subscription_product_info(
        &self,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT p.name, pv.name
             FROM subscriptions sub
             JOIN product_variants pv ON pv.id = sub.variant_id
             JOIN products p ON p.id = pv.product_id
             WHERE sub.id = $1",
        )
        .bind(subscription_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    // ── GoCardless payment operations ─────────────────────────────────

    /// Find an order awaiting payment (status = `pending_payment`).
    pub async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<PendingOrderPayment>, sqlx::Error> {
        sqlx::query_as::<_, PendingOrderPayment>(
            "SELECT id, order_number, total FROM orders WHERE id = $1 AND status = 'pending_payment'",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a `GoCardless` payment record (redirect-flow path with charge date).
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_gocardless_payment(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        redirect_flow_id: &str,
        amount: Decimal,
        status: &str,
        charge_date: NaiveDate,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO gocardless_payments
                 (order_id, gocardless_payment_id, mandate_id, redirect_flow_id,
                  amount, currency, status, charge_date)
               VALUES ($1, $2, $3, $4, $5, 'GBP', $6, $7)
               RETURNING id",
        )
        .bind(order_id)
        .bind(gocardless_payment_id)
        .bind(mandate_id)
        .bind(redirect_flow_id)
        .bind(amount)
        .bind(status)
        .bind(charge_date)
        .fetch_one(&self.pool)
        .await
    }

    /// Insert a `GoCardless` Instant Bank Pay record (no redirect flow / charge date).
    pub async fn insert_gocardless_payment_ibp(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO gocardless_payments
                 (order_id, gocardless_payment_id, mandate_id, amount, currency, status)
               VALUES ($1, $2, $3, $4, 'GBP', $5)
               RETURNING id",
        )
        .bind(order_id)
        .bind(gocardless_payment_id)
        .bind(mandate_id)
        .bind(amount)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    /// Find the subscription id linked to an order via its billing cycle.
    pub async fn find_subscription_id_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT subscription_id FROM subscription_cycles WHERE order_id = $1")
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Get the latest `GoCardless` payment status for an order.
    pub async fn get_payment_status(
        &self,
        order_id: Uuid,
    ) -> Result<Option<GoCardlessPaymentStatus>, sqlx::Error> {
        sqlx::query_as::<_, GoCardlessPaymentStatus>(
            r"SELECT status, amount, charge_date, paid_at
               FROM gocardless_payments
               WHERE order_id = $1
               ORDER BY created_at DESC
               LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Mark a `GoCardless` payment as confirmed and paid.
    pub async fn mark_payment_confirmed(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE gocardless_payments SET status = 'confirmed', paid_at = now(), updated_at = now()
             WHERE gocardless_payment_id = $1",
        )
        .bind(gocardless_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark a `GoCardless` payment as failed.
    pub async fn mark_payment_failed(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE gocardless_payments SET status = 'failed', failed_at = now(), updated_at = now()
             WHERE gocardless_payment_id = $1",
        )
        .bind(gocardless_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark a `GoCardless` payment as submitted.
    pub async fn mark_payment_submitted(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE gocardless_payments SET status = 'submitted', updated_at = now()
             WHERE gocardless_payment_id = $1",
        )
        .bind(gocardless_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark an order paid by its `GoCardless` payment id. Returns the order id.
    pub async fn mark_order_paid_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE orders SET status = 'paid', updated_at = now()
             WHERE id = (SELECT order_id FROM gocardless_payments WHERE gocardless_payment_id = $1)
             RETURNING id",
        )
        .bind(gocardless_payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Get the order id associated with a `GoCardless` payment.
    pub async fn get_order_id_by_payment(
        &self,
        gocardless_payment_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT order_id FROM gocardless_payments WHERE gocardless_payment_id = $1",
        )
        .bind(gocardless_payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Fetch order details (number, email, first name, total) for payment emails.
    pub async fn get_order_email_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<OrderEmailInfo>, sqlx::Error> {
        sqlx::query_as::<_, OrderEmailInfo>(
            "SELECT order_number, email, first_name, total, shipping_cost, discount_amount, promo_code, secure_token::TEXT AS secure_token, created_at, shipping_address, payment_method FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    // ── Worker methods (called by subscription_worker) ───────────────

    /// Fetch joined row for a subscription invoice email:
    /// `(email, first_name, product_name, variant_name, quantity,
    ///   price_locked_text, order_number, secure_token_text)`.
    pub async fn find_invoice_email_info(
        &self,
        order_id: Uuid,
        subscription_id: Uuid,
    ) -> Result<Option<(String, String, String, String, i32, String, String, String)>, sqlx::Error>
    {
        sqlx::query_as::<_, (String, String, String, String, i32, String, String, String)>(
            r"SELECT u.email, u.first_name, p.name, pv.name, sub.quantity,
                      CAST(sub.price_locked AS TEXT), o.order_number, o.secure_token::TEXT
               FROM users u
               JOIN subscriptions sub ON sub.user_id = u.id
               JOIN product_variants pv ON pv.id = sub.variant_id
               JOIN products p ON p.id = pv.product_id
               JOIN orders o ON o.id = $1
               WHERE sub.id = $2",
        )
        .bind(order_id)
        .bind(subscription_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a `GoCardless` payment record for a mandate-based recurring
    /// billing cycle (no redirect flow, has a charge date).
    pub async fn insert_gocardless_mandate_payment(
        &self,
        order_id: Uuid,
        gocardless_payment_id: &str,
        mandate_id: &str,
        amount: Decimal,
        status: &str,
        charge_date: NaiveDate,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO gocardless_payments
                 (order_id, gocardless_payment_id, mandate_id, amount, currency, status, charge_date)
               VALUES ($1, $2, $3, $4, 'GBP', $5, $6)",
        )
        .bind(order_id)
        .bind(gocardless_payment_id)
        .bind(mandate_id)
        .bind(amount)
        .bind(status)
        .bind(charge_date)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_filters_defaults() {
        let filters = SubscriptionFilters {
            status: None,
            user_id: None,
            page: None,
            per_page: None,
        };
        assert!(filters.status.is_none());
        assert!(filters.user_id.is_none());
        assert!(filters.page.is_none());
        assert!(filters.per_page.is_none());
    }
}
