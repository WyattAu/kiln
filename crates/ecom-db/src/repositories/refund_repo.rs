use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::{PgConnection, PgPool};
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
    /// Categorised reason: `damaged`, `not_received`, `wrong_item`,
    /// `changed_mind`, `quality`, `other`.
    pub reason_category: Option<String>,
    /// `true` when the refund was initiated by the customer.
    pub customer_requested: Option<bool>,
    /// Refund disbursement method: `original`, `store_credit`, `bank_transfer`.
    pub refund_method: Option<String>,
    /// Free-form message submitted by the customer.
    pub customer_message: Option<String>,
    /// Internal notes recorded by an admin/manager.
    pub admin_notes: Option<String>,
    /// Return-shipment tracking number (optional).
    pub tracking_number: Option<String>,
    /// `true` once returned goods have been physically received.
    pub return_received: Option<bool>,
    /// Timestamp at which returned goods were received.
    pub return_received_at: Option<DateTime<Utc>>,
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

    /// Column list shared by every `SELECT` / `RETURNING` clause so all
    /// [`RefundRow`] fields are populated consistently.
    const COLUMNS: &'static str = r"id, order_id, payment_id, amount, reason, status::text,
            processed_by, created_at, updated_at, processed_at, notes,
            reason_category, customer_requested, refund_method, customer_message,
            admin_notes, tracking_number, return_received, return_received_at";

    /// Serialize refund admission for one order, then re-check the cap
    /// inside the same transaction.
    ///
    /// This is the guarantee behind over-refund prevention. Reading the sum
    /// and then inserting is check-then-act: two concurrent refund requests
    /// both read the same committed total, both pass, both insert — the
    /// classic double-spend. The per-order advisory lock (held until the
    /// transaction ends) serializes them, and READ COMMITTED's fresh
    /// per-statement snapshot means the loser re-reads the sum *after* the
    /// winner committed, so it sees the real total and is refused.
    ///
    /// Returns `false` when the request must be refused. Refused refunds
    /// are never distinguishable from rejected ones in the sum (same
    /// `status NOT IN (...)` filter the HTTP layer uses), which is what
    /// keeps the two layers consistent.
    async fn admit_locked(
        conn: &mut PgConnection,
        order_id: Uuid,
        amount: Decimal,
        captured: Decimal,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))")
            .bind(order_id)
            .execute(&mut *conn)
            .await?;
        let (admitted,): (bool,) = sqlx::query_as(
            "SELECT COALESCE(SUM(amount), 0) + $2 <= $3
               FROM refunds
              WHERE order_id = $1 AND status NOT IN ('rejected', 'failed')",
        )
        .bind(order_id)
        .bind(amount)
        .bind(captured)
        .fetch_one(&mut *conn)
        .await?;
        Ok(admitted)
    }

    /// Insert a refund, **capped against the captured total**.
    ///
    /// `Ok(None)` means the cap refused it — under the lock, against the
    /// committed total, so a caller cannot talk the engine into an
    /// over-refund by racing itself. The uncapped `INSERT` this replaces
    /// had no way to say no.
    pub async fn create_capped(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason: &str,
        captured: Decimal,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !Self::admit_locked(&mut tx, order_id, amount, captured).await? {
            tx.rollback().await?;
            return Ok(None);
        }
        let id: (Uuid,) = sqlx::query_as(
            "INSERT INTO refunds (order_id, payment_id, amount, reason)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(order_id)
        .bind(payment_id)
        .bind(amount)
        .bind(reason)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id.0))
    }

    /// Customer-initiated refund request, **capped against the captured
    /// total** — same admission as [`Self::create_capped`], with the
    /// categorised reason and the customer's message.
    #[allow(clippy::too_many_arguments)]
    pub async fn request_refund_capped(
        &self,
        order_id: Uuid,
        payment_id: Option<Uuid>,
        amount: Decimal,
        reason_category: &str,
        reason: &str,
        customer_message: Option<&str>,
        captured: Decimal,
    ) -> Result<Option<RefundRow>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !Self::admit_locked(&mut tx, order_id, amount, captured).await? {
            tx.rollback().await?;
            return Ok(None);
        }
        let row = sqlx::query_as::<_, RefundRow>(&format!(
            r"INSERT INTO refunds
                 (order_id, payment_id, amount, reason, reason_category,
                  customer_requested, customer_message, status)
             VALUES ($1, $2, $3, $4, $5, true, $6, 'pending')
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(order_id)
        .bind(payment_id)
        .bind(amount)
        .bind(reason)
        .bind(reason_category)
        .bind(customer_message)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(row))
    }

    /// Admin approves a pending refund, recording the disbursement method.
    pub async fn approve_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        refund_method: &str,
        admin_notes: Option<&str>,
    ) -> Result<RefundRow, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            r"UPDATE refunds SET
                 status = 'approved', processed_by = $2,
                 refund_method = $3, admin_notes = $4,
                 updated_at = now()
             WHERE id = $1 AND status IN ('pending')
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(id)
        .bind(processed_by)
        .bind(refund_method)
        .bind(admin_notes)
        .fetch_one(&self.pool)
        .await
    }

    /// Admin rejects a pending refund with a reason.
    pub async fn reject_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
        admin_notes: Option<&str>,
    ) -> Result<RefundRow, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            r"UPDATE refunds SET
                 status = 'rejected', processed_by = $2, admin_notes = $3,
                 updated_at = now()
             WHERE id = $1 AND status IN ('pending', 'approved')
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(id)
        .bind(processed_by)
        .bind(admin_notes)
        .fetch_one(&self.pool)
        .await
    }

    /// Mark returned goods as physically received.
    pub async fn mark_return_received(
        &self,
        id: Uuid,
        tracking_number: Option<&str>,
    ) -> Result<RefundRow, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            r"UPDATE refunds SET
                 return_received = true, return_received_at = now(),
                 tracking_number = COALESCE($2, tracking_number),
                 updated_at = now()
             WHERE id = $1
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(id)
        .bind(tracking_number)
        .fetch_one(&self.pool)
        .await
    }

    /// Mark a refund as processed/completed and stamp `processed_at`.
    pub async fn process_refund(
        &self,
        id: Uuid,
        processed_by: Uuid,
    ) -> Result<RefundRow, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            r"UPDATE refunds SET
                 status = 'completed', processed_by = $2,
                 processed_at = now(), updated_at = now()
             WHERE id = $1 AND status IN ('approved', 'processing', 'pending')
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(id)
        .bind(processed_by)
        .fetch_one(&self.pool)
        .await
    }

    /// Fetch a single refund by id.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<RefundRow>, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            "SELECT {} FROM refunds WHERE id = $1",
            Self::COLUMNS
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// List all refunds for an order, newest first.
    pub async fn list_by_order(&self, order_id: Uuid) -> Result<Vec<RefundRow>, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            "SELECT {} FROM refunds WHERE order_id = $1 ORDER BY created_at DESC",
            Self::COLUMNS
        ))
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    /// List all refunds awaiting admin action (`pending`), oldest first.
    pub async fn list_pending(&self) -> Result<Vec<RefundRow>, sqlx::Error> {
        sqlx::query_as::<_, RefundRow>(&format!(
            "SELECT {} FROM refunds WHERE status = 'pending' ORDER BY created_at ASC",
            Self::COLUMNS
        ))
        .fetch_all(&self.pool)
        .await
    }

    /// Paginated list of refunds optionally filtered by status.
    ///
    /// Returns `(rows, total_count)`. When `status` is `None` all statuses are
    /// returned.
    pub async fn list_with_filters(
        &self,
        status: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<RefundRow>, i64), sqlx::Error> {
        let offset = (page - 1).max(0) * limit;

        // Bind the filter as the enum type (`$1::refund_status`) instead of
        // casting the column (`status::text`) so Postgres can use the
        // `idx_refunds_status` index. An invalid literal fails fast with a
        // cast error rather than silently returning zero rows.
        let rows = if let Some(st) = status {
            sqlx::query_as::<_, RefundRow>(&format!(
                "SELECT {} FROM refunds WHERE status = $1::refund_status ORDER BY created_at DESC LIMIT $2 OFFSET $3",
                Self::COLUMNS
            ))
            .bind(st)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query_as::<_, RefundRow>(&format!(
                "SELECT {} FROM refunds ORDER BY created_at DESC LIMIT $1 OFFSET $2",
                Self::COLUMNS
            ))
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?
        };

        let total: (i64,) = if let Some(st) = status {
            sqlx::query_as("SELECT COUNT(*) FROM refunds WHERE status = $1::refund_status")
                .bind(st)
                .fetch_one(&self.pool)
                .await?
        } else {
            sqlx::query_as("SELECT COUNT(*) FROM refunds")
                .fetch_one(&self.pool)
                .await?
        };

        Ok((rows, total.0))
    }

    /// Sum the amount of all non-rejected/non-failed refunds for an order.
    ///
    /// This represents the amount already committed against the order total and
    /// is used by the eligibility engine to cap partial refunds.
    pub async fn sum_refundable_by_order(&self, order_id: Uuid) -> Result<Decimal, sqlx::Error> {
        let (total,): (Decimal,) = sqlx::query_as(
            r"SELECT COALESCE(SUM(amount), 0) FROM refunds
              WHERE order_id = $1 AND status NOT IN ('rejected', 'failed')",
        )
        .bind(order_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    /// Set a refund's status to `processing`.
    ///
    /// Status-guarded: a `completed` (or `rejected`/`failed`) refund must
    /// never be resurrected — the historic unguarded UPDATE allowed a
    /// completed refund to be flipped back to `processing` and then
    /// processed again, double-issuing store credit and double-restoring
    /// stock.
    pub async fn mark_processing(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE refunds SET status = 'processing', updated_at = now()
             WHERE id = $1 AND status IN ('pending', 'approved')",
        )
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_constant_contains_all_fields() {
        // Sanity check: every RefundRow field name appears in the shared column list.
        for field in [
            "id",
            "order_id",
            "payment_id",
            "amount",
            "reason",
            "status",
            "processed_by",
            "created_at",
            "updated_at",
            "processed_at",
            "notes",
            "reason_category",
            "customer_requested",
            "refund_method",
            "customer_message",
            "admin_notes",
            "tracking_number",
            "return_received",
            "return_received_at",
        ] {
            assert!(
                RefundRepo::COLUMNS.contains(field),
                "column `{field}` missing from COLUMNS constant"
            );
        }
    }
}
