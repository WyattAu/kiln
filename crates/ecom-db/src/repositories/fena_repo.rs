use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Full `fena_payments` row.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FenaPaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub fena_payment_id: String,
    pub amount: Decimal,
    pub status: String,
    pub checkout_url: Option<String>,
    pub paid_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Status snapshot used by the public status endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FenaStatusRow {
    pub status: String,
    pub checkout_url: Option<String>,
    pub amount: Decimal,
    pub paid_at: Option<DateTime<Utc>>,
}

/// Repository for `fena_payments` table operations.
#[derive(Clone)]
pub struct FenaRepo {
    pool: PgPool,
}

impl FenaRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Find a FENA payment by its primary key.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<FenaPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, FenaPaymentRow>(
            r"SELECT id, order_id, fena_payment_id, amount, status, checkout_url,
                      paid_at, created_at, updated_at
               FROM fena_payments WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find an order eligible for a FENA payment (must be `pending_payment`).
    ///
    /// Returns `(id, order_number, total)` when the order is awaiting payment.
    pub async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Decimal)>(
            "SELECT id, order_number, total FROM orders WHERE id = $1 AND status = 'pending_payment'",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a new FENA payment row. Returns the new row id.
    pub async fn create_payment(
        &self,
        order_id: Uuid,
        fena_payment_id: &str,
        amount: Decimal,
        checkout_url: &str,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO fena_payments (order_id, fena_payment_id, amount, status, checkout_url)
               VALUES ($1, $2, $3, 'pending', $4)
               RETURNING id",
        )
        .bind(order_id)
        .bind(fena_payment_id)
        .bind(amount)
        .bind(checkout_url)
        .fetch_one(&self.pool)
        .await
    }

    /// Fetch the latest FENA payment status for an order.
    pub async fn get_status_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<FenaStatusRow>, sqlx::Error> {
        sqlx::query_as::<_, FenaStatusRow>(
            r"SELECT status, checkout_url, amount, paid_at
               FROM fena_payments
               WHERE order_id = $1
               ORDER BY created_at DESC
               LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a FENA payment by its `fena_payment_id`.
    ///
    /// Returns `(id, order_id, status)` for webhook processing.
    pub async fn find_by_fena_payment_id(
        &self,
        fena_payment_id: &str,
    ) -> Result<Option<(Uuid, Uuid, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT id, order_id, status FROM fena_payments WHERE fena_payment_id = $1",
        )
        .bind(fena_payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Update a FENA payment's status and `paid_at` timestamp.
    pub async fn update_payment_status(
        &self,
        payment_id: Uuid,
        status: &str,
        paid_at: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE fena_payments SET status = $1, paid_at = $2, updated_at = now() WHERE id = $3",
        )
        .bind(status)
        .bind(paid_at)
        .bind(payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark an order as paid (called after a successful FENA webhook).
    pub async fn mark_order_paid(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE orders SET status = 'paid', updated_at = now() WHERE id = $1")
            .bind(order_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Fetch email recipient details for an order.
    ///
    /// Returns `(order_number, email, first_name, total, shipping_cost)` for the
    /// payment-received email, or `None` if the order does not exist.
    pub async fn get_order_email_details(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, Decimal, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, String, Decimal, Decimal)>(
            "SELECT order_number, email, first_name, total, shipping_cost FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }
}
