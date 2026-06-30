use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `refunds` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RefundRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub payment_id: Option<Uuid>,
    pub amount: Decimal,
    pub reason: String,
    pub status: String,
    pub processed_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub processed_at: Option<DateTime<Utc>>,
    pub notes: Option<String>,
}

/// Repository for refund database operations.
#[derive(Clone)]
pub struct RefundRepo {
    pool: PgPool,
}

impl RefundRepo {
    /// Create a new refund repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Insert a new refund row and return its id.
    pub async fn create(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason: &str,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO refunds (order_id, payment_id, amount, reason) VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(order_id)
        .bind(payment_id)
        .bind(amount)
        .bind(reason)
        .fetch_one(&self.pool)
        .await
    }

    /// Set a refund's status to `processing`.
    pub async fn mark_processing(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE refunds SET status = 'processing', updated_at = now() WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Count all refunds.
    pub async fn count_all(&self) -> Result<i64, sqlx::Error> {
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM refunds")
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// Sum the total amount of completed refunds.
    pub async fn sum_completed_amount(&self) -> Result<Decimal, sqlx::Error> {
        let (total,): (Decimal,) = sqlx::query_as(
            "SELECT COALESCE(SUM(amount), 0) FROM refunds WHERE status = 'completed'",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    /// Count refunds grouped by status (ordered by status name).
    pub async fn count_by_status(&self) -> Result<Vec<(String, i64)>, sqlx::Error> {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT status::text, COUNT(*) FROM refunds GROUP BY status ORDER BY status",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// List all refunds for an order, newest first.
    pub async fn list_by_order(&self, order_id: Uuid) -> Result<Vec<RefundRow>, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(
            r"SELECT id, order_id, payment_id, amount, reason, status::text, processed_by,
                      created_at, updated_at, processed_at, notes
               FROM refunds WHERE order_id = $1 ORDER BY created_at DESC",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }
}
