//! Repository for Bacs Direct Debit mandates and payments.
//!
//! Provider-agnostic — works with any UK Bacs-approved DD bureau
//! (`SmartDebit`, London & Zurich, etc.) configured via env vars.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BacsDdMandateRow {
    pub id: Uuid,
    pub subscription_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub mandate_reference: String,
    pub provider: String,
    pub account_name: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub cancelled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BacsDdPaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub mandate_id: Option<Uuid>,
    pub provider_payment_id: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub charge_date: Option<NaiveDate>,
    pub failure_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub cleared_at: Option<DateTime<Utc>>,
}

/// Repository for Bacs DD database operations.
#[derive(Clone)]
pub struct BacsDdRepo {
    pool: PgPool,
}

impl BacsDdRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    // ── Mandates ──────────────────────────────────────────────────

    pub async fn create_mandate(
        &self,
        subscription_id: Option<Uuid>,
        user_id: Option<Uuid>,
        mandate_reference: &str,
        provider: &str,
        account_name: Option<&str>,
    ) -> Result<BacsDdMandateRow, sqlx::Error> {
        sqlx::query_as::<_, BacsDdMandateRow>(
            r"INSERT INTO bacs_dd_mandates (subscription_id, user_id, mandate_reference, provider, account_name)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING *",
        )
        .bind(subscription_id)
        .bind(user_id)
        .bind(mandate_reference)
        .bind(provider)
        .bind(account_name)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_active_by_subscription(
        &self,
        subscription_id: Uuid,
    ) -> Result<Option<BacsDdMandateRow>, sqlx::Error> {
        sqlx::query_as::<_, BacsDdMandateRow>(
            "SELECT * FROM bacs_dd_mandates WHERE subscription_id = $1 AND status = 'active' LIMIT 1",
        )
        .bind(subscription_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn cancel_mandate(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE bacs_dd_mandates SET status = 'cancelled', cancelled_at = NOW() WHERE id = $1 AND status = 'active'",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    // ── Payments ──────────────────────────────────────────────────

    pub async fn create_payment(
        &self,
        order_id: Uuid,
        mandate_id: Option<Uuid>,
        provider_payment_id: Option<&str>,
        amount: i64,
        charge_date: Option<NaiveDate>,
    ) -> Result<BacsDdPaymentRow, sqlx::Error> {
        sqlx::query_as::<_, BacsDdPaymentRow>(
            r"INSERT INTO bacs_dd_payments (order_id, mandate_id, provider_payment_id, amount, charge_date)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING *",
        )
        .bind(order_id)
        .bind(mandate_id)
        .bind(provider_payment_id)
        .bind(amount)
        .bind(charge_date)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<BacsDdPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, BacsDdPaymentRow>(
            "SELECT * FROM bacs_dd_payments WHERE order_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn find_by_provider_id(
        &self,
        provider_payment_id: &str,
    ) -> Result<Option<BacsDdPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, BacsDdPaymentRow>(
            "SELECT * FROM bacs_dd_payments WHERE provider_payment_id = $1",
        )
        .bind(provider_payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn mark_cleared(&self, provider_payment_id: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE bacs_dd_payments SET
                status = 'cleared', cleared_at = NOW(), updated_at = NOW()
              WHERE provider_payment_id = $1 AND status != 'cleared'",
        )
        .bind(provider_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mark_failed(
        &self,
        provider_payment_id: &str,
        reason: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE bacs_dd_payments SET
                status = 'failed', failure_reason = $2, updated_at = NOW()
              WHERE provider_payment_id = $1 AND status NOT IN ('failed', 'cleared')",
        )
        .bind(provider_payment_id)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn mark_submitted(&self, provider_payment_id: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE bacs_dd_payments SET
                status = 'submitted', updated_at = NOW()
              WHERE provider_payment_id = $1 AND status = 'pending'",
        )
        .bind(provider_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
