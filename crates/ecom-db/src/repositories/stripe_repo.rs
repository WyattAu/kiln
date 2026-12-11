//! Repository for the `stripe_payments` table.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `stripe_payments` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct StripePaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub payment_intent_id: String,
    pub client_secret: String,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub payment_method_id: Option<String>,
    pub card_brand: Option<String>,
    pub card_last4: Option<String>,
    pub receipt_url: Option<String>,
    /// Which method settled (card, wallets, APMs, per Stripe's method
    /// list; NULL = legacy row).
    pub payment_method_type: Option<String>,
    /// Set iff the payment was funded by an ACP allowance payload;
    /// carries the allowance's `checkout_session_id` (migration
    /// 1790000246). NULL = not allowance-funded.
    pub allowance_session_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
}

/// Input for creating a new Stripe payment record.
#[derive(Debug)]
pub struct CreateStripePayment {
    pub order_id: Uuid,
    pub payment_intent_id: String,
    pub client_secret: String,
    pub amount: i64,
    pub currency: String,
    /// The ACP allowance's `checkout_session_id` when the payment is
    /// allowance-funded (FRAUD-POSTURE.md Tier 1); `None` for every
    /// existing funding path. The daily aggregate cap counts rows
    /// where this is set.
    pub allowance_session_id: Option<String>,
}

const COLUMNS: &str = r"id, order_id, payment_intent_id, client_secret, amount, currency,
       status, payment_method_id, card_brand, card_last4, receipt_url, payment_method_type,
       allowance_session_id, created_at, updated_at, confirmed_at";

/// Repository for Stripe payment database operations.
#[derive(Clone)]
pub struct StripeRepo {
    pool: PgPool,
}

impl StripeRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        input: CreateStripePayment,
    ) -> Result<StripePaymentRow, sqlx::Error> {
        let query = format!(
            r"INSERT INTO stripe_payments (order_id, payment_intent_id, client_secret, amount, currency, allowance_session_id)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING {COLUMNS}"
        );
        sqlx::query_as::<_, StripePaymentRow>(&query)
            .bind(input.order_id)
            .bind(input.payment_intent_id)
            .bind(input.client_secret)
            .bind(input.amount)
            .bind(input.currency)
            .bind(input.allowance_session_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Per-user daily aggregate cap query (FRAUD-POSTURE.md Tier 1
    /// item 3, migration 1790000246).
    ///
    /// Counts the allowance-funded Stripe payments for one order email
    /// that count against the UTC-day cap. The status filter is an
    /// enumeration of the statuses this engine writes
    /// (`requires_payment_method` on insert, `succeeded` on confirm)
    /// with no exclusion list: a status added later also counts toward
    /// the cap, which is the fail-closed direction. The aggregate
    /// identity is the order email, not a users-table account: checkout
    /// is email-based (`orders` has no `user_id`) and agent checkouts
    /// need not hold accounts.
    ///
    /// This query is a FAST-PATH PRE-CHECK, not the enforcement, and it
    /// does not by itself make concurrent admissions safe: two callers
    /// can read the same count before either inserts. The enforcement
    /// is the day-key unique index (migration 1790000247), which
    /// rejects the second same-day insert with 23505 at the schema
    /// layer, however the admissions interleave.
    pub async fn count_allowance_payments_for_email_today(
        &self,
        email: &str,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r"SELECT count(*) FROM stripe_payments sp
       JOIN orders o ON o.id = sp.order_id
       WHERE sp.allowance_session_id IS NOT NULL
         AND o.email = $1
         AND sp.created_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'",
        )
        .bind(email)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<StripePaymentRow>, sqlx::Error> {
        let query = format!(r"SELECT {COLUMNS} FROM stripe_payments WHERE order_id = $1");
        sqlx::query_as::<_, StripePaymentRow>(&query)
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_intent_id(
        &self,
        payment_intent_id: &str,
    ) -> Result<Option<StripePaymentRow>, sqlx::Error> {
        let query = format!(r"SELECT {COLUMNS} FROM stripe_payments WHERE payment_intent_id = $1");
        sqlx::query_as::<_, StripePaymentRow>(&query)
            .bind(payment_intent_id)
            .fetch_optional(&self.pool)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn mark_confirmed(
        &self,
        payment_intent_id: &str,
        payment_method_id: Option<&str>,
        card_brand: Option<&str>,
        card_last4: Option<&str>,
        receipt_url: Option<&str>,
        payment_method_type: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE stripe_payments SET
                status = 'succeeded',
                payment_method_id = COALESCE($2, payment_method_id),
                card_brand = COALESCE($3, card_brand),
                card_last4 = COALESCE($4, card_last4),
                receipt_url = COALESCE($5, receipt_url),
                payment_method_type = COALESCE($6, payment_method_type),
                confirmed_at = NOW(),
                updated_at = NOW()
              WHERE payment_intent_id = $1 AND status != 'succeeded'",
        )
        .bind(payment_intent_id)
        .bind(payment_method_id)
        .bind(card_brand)
        .bind(card_last4)
        .bind(receipt_url)
        .bind(payment_method_type)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
