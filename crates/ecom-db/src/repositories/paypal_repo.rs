//! Repository for the `paypal_payments` table.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PayPalPaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub paypal_order_id: String,
    pub capture_id: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub payer_email: Option<String>,
    pub payer_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub captured_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct PayPalRepo {
    pool: PgPool,
}

impl PayPalRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        order_id: Uuid,
        paypal_order_id: &str,
        amount: i64,
        currency: &str,
    ) -> Result<PayPalPaymentRow, sqlx::Error> {
        sqlx::query_as::<_, PayPalPaymentRow>(
            r"INSERT INTO paypal_payments (order_id, paypal_order_id, amount, currency)
             VALUES ($1, $2, $3, $4)
             RETURNING *",
        )
        .bind(order_id)
        .bind(paypal_order_id)
        .bind(amount)
        .bind(currency)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<PayPalPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, PayPalPaymentRow>("SELECT * FROM paypal_payments WHERE order_id = $1")
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn find_by_paypal_id(
        &self,
        paypal_order_id: &str,
    ) -> Result<Option<PayPalPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, PayPalPaymentRow>(
            "SELECT * FROM paypal_payments WHERE paypal_order_id = $1",
        )
        .bind(paypal_order_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn mark_captured(
        &self,
        paypal_order_id: &str,
        capture_id: &str,
        payer_email: Option<&str>,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE paypal_payments SET
                status = 'captured', capture_id = $2,
                payer_email = COALESCE($3, payer_email),
                payer_name = COALESCE($4, payer_name),
                captured_at = NOW(), updated_at = NOW()
              WHERE paypal_order_id = $1 AND status != 'captured'",
        )
        .bind(paypal_order_id)
        .bind(capture_id)
        .bind(payer_email)
        .bind(payer_name)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
