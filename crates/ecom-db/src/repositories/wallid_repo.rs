//! Repository for the `wallid_payments` table.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct WallidPaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub wallid_payment_id: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub checkout_url: Option<String>,
    pub payer_name: Option<String>,
    pub payer_reference: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct WallidRepo {
    pool: PgPool,
}

impl WallidRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(
        &self,
        order_id: Uuid,
        wallid_payment_id: Option<&str>,
        amount: i64,
        currency: &str,
        checkout_url: Option<&str>,
    ) -> Result<WallidPaymentRow, sqlx::Error> {
        // Currency is normalised to lowercase to match the column default
        // (`'gbp'`) and the row's `currency` text values everywhere else.
        sqlx::query_as::<_, WallidPaymentRow>(
            r"INSERT INTO wallid_payments (order_id, wallid_payment_id, amount, currency, checkout_url)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING *",
        )
        .bind(order_id)
        .bind(wallid_payment_id)
        .bind(amount)
        .bind(currency.to_lowercase())
        .bind(checkout_url)
        .fetch_one(&self.pool)
        .await
    }

    pub async fn find_by_order_id(
        &self,
        order_id: Uuid,
    ) -> Result<Option<WallidPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, WallidPaymentRow>(
            "SELECT * FROM wallid_payments WHERE order_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn find_by_wallid_id(
        &self,
        wallid_payment_id: &str,
    ) -> Result<Option<WallidPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, WallidPaymentRow>(
            "SELECT * FROM wallid_payments WHERE wallid_payment_id = $1",
        )
        .bind(wallid_payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn mark_completed(
        &self,
        wallid_payment_id: &str,
        payer_name: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE wallid_payments SET
                status = 'completed',
                payer_name = COALESCE($2, payer_name),
                confirmed_at = NOW(),
                updated_at = NOW()
              WHERE wallid_payment_id = $1 AND status != 'completed'",
        )
        .bind(wallid_payment_id)
        .bind(payer_name)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// List pending Wallid payments within the reconciliation horizon
    /// whose order is still awaiting payment.
    pub async fn list_pending_for_reconciliation(
        &self,
        max_age_hours: i64,
    ) -> Result<Vec<WallidPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, WallidPaymentRow>(
            r"SELECT p.* FROM wallid_payments p
               JOIN orders o ON o.id = p.order_id
               WHERE p.status = 'pending'
                 AND o.status IN ('pending_payment', 'under_review')
                 AND p.created_at > now() - make_interval(hours => $1::int)
               ORDER BY p.created_at ASC
               LIMIT 100",
        )
        .bind(max_age_hours)
        .fetch_all(&self.pool)
        .await
    }

    /// Mark a payment abandoned (past the reconciliation horizon;
    /// wallid vocab has no 'abandoned' so 'expired' carries the meaning).
    pub async fn mark_abandoned(&self, wallid_payment_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE wallid_payments SET status = 'expired', updated_at = now()              WHERE wallid_payment_id = $1",
        )
        .bind(wallid_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn mark_failed(&self, wallid_payment_id: &str) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE wallid_payments SET
                status = 'failed', updated_at = NOW()
              WHERE wallid_payment_id = $1 AND status NOT IN ('completed', 'failed')",
        )
        .bind(wallid_payment_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
