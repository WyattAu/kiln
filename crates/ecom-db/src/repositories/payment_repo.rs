use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Basic payment row used by the public payment lookup and SSE stream.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PaymentBasic {
    pub id: Uuid,
    pub order_id: Uuid,
    pub coin: String,
    pub amount: Decimal,
    pub payment_address: String,
    pub status: String,
    pub confirmations: i32,
    pub required_confirmations: i32,
    pub expires_at: DateTime<Utc>,
    pub tx_hash: Option<String>,
    pub network: String,
}

/// Payment row for the admin order-detail view — full on-chain context.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PaymentDetailRow {
    pub coin: String,
    pub network: String,
    pub amount: Decimal,
    pub status: String,
    pub confirmations: i32,
    pub required_confirmations: i32,
    pub tx_hash: Option<String>,
    pub payment_address: Option<String>,
    pub exchange_rate: Option<Decimal>,
    pub locked_price: Option<Decimal>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Combined payment row from the `payments` and `gocardless_payments` tables.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub method: String,
    pub amount: Decimal,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// Aggregate payment counts used by the admin stats endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaymentStats {
    pub crypto_total: i64,
    pub crypto_pending: i64,
    pub crypto_confirmed: i64,
    pub gc_total: i64,
    pub gc_pending: i64,
    pub gc_confirmed: i64,
    pub expired: i64,
    /// Sum of `amount` over completed crypto payments.
    pub crypto_completed_amount: Decimal,
    /// Sum of `amount` over confirmed `GoCardless` payments.
    pub gc_confirmed_amount: Decimal,
}

/// A pending payment row from the database, extended with amount for verification.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PendingPayment {
    /// Payment UUID.
    pub id: Uuid,
    /// Coin identifier (btc, eth, etc.).
    pub coin: String,
    /// The payment address to check.
    pub payment_address: String,
    /// Required confirmations for this payment.
    pub required_confirmations: i32,
    /// Expiry timestamp.
    pub expires_at: DateTime<Utc>,
    /// Expected crypto amount (for amount verification).
    #[sqlx(default)]
    pub amount: Decimal,
    /// Blockchain network (mainnet, bsc, polygon, arbitrum, tron).
    #[sqlx(default)]
    pub network: String,
}

/// Repository for payment database operations.
#[derive(Clone)]
pub struct PaymentRepo {
    pool: PgPool,
}

impl PaymentRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Record an overpayment's excess (in the coin's smallest units) on a
    /// confirmed payment — the durable half of the overpayment signal
    /// (cycle 8 iteration 2; the alert is the ephemeral half). The write
    /// is status-independent and deliberately overwrite-on-repeat: a
    /// second late transfer that deepens the excess re-records it.
    pub async fn record_paid_over(
        &self,
        payment_id: Uuid,
        excess_smallest_units: i64,
    ) -> Result<u64, sqlx::Error> {
        sqlx::query("UPDATE payments SET paid_over_smallest_units = $2 WHERE id = $1")
            .bind(payment_id)
            .bind(excess_smallest_units)
            .execute(&self.pool)
            .await
            .map(|r| r.rows_affected())
    }

    /// Find a pending order by its secure token, returning `(id, status, total)`.
    pub async fn find_pending_order_by_token(
        &self,
        token: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Decimal)>(
            "SELECT id, status::text, total FROM orders WHERE secure_token = $1 AND status = 'pending_payment'",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a new crypto payment and return its id.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_payment(
        &self,
        order_id: Uuid,
        coin: &str,
        amount: Decimal,
        wallet_address: &str,
        payment_address: &str,
        required_confirmations: i32,
        expires_at: DateTime<Utc>,
        exchange_rate: Decimal,
        network: &str,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO payments (order_id, coin, amount, wallet_address, payment_address, required_confirmations, expires_at, exchange_rate, network)
               VALUES ($1, $2::crypto_coin, $3, $4, $5, $6, $7, $8, $9)
               RETURNING id",
        )
        .bind(order_id)
        .bind(coin)
        .bind(amount)
        .bind(wallet_address)
        .bind(payment_address)
        .bind(required_confirmations)
        .bind(expires_at)
        .bind(exchange_rate)
        .bind(network)
        .fetch_one(&self.pool)
        .await
    }

    /// Find a payment by id (full row including `network`).
    pub async fn find_basic_by_id(&self, id: Uuid) -> Result<Option<PaymentBasic>, sqlx::Error> {
        sqlx::query_as::<_, PaymentBasic>(
            "SELECT id, order_id, coin::text, amount, payment_address, status::text, confirmations, required_confirmations, expires_at, tx_hash, network FROM payments WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a payment by id for the SSE stream (omits `network`, matching the
    /// original stream query).
    pub async fn find_stream_by_id(&self, id: Uuid) -> Result<Option<PaymentBasic>, sqlx::Error> {
        sqlx::query_as::<_, PaymentBasic>(
            "SELECT id, order_id, coin::text, amount, payment_address, status::text, confirmations, required_confirmations, expires_at, tx_hash FROM payments WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// List combined crypto + `GoCardless` payments (paginated).
    ///
    /// When `exclude_test` is true, payments belonging to internal/test
    /// orders (deployment-configured `TEST_EMAIL_DOMAINS`) are omitted.
    pub async fn list_combined(
        &self,
        limit: i64,
        offset: i64,
        exclude_test: bool,
    ) -> Result<Vec<PaymentRow>, sqlx::Error> {
        let test_exclusion = if exclude_test {
            format!(
                "LEFT JOIN orders o ON o.id = combined.order_id WHERE 1=1{}",
                ecom_core::tenancy::sql_test_email_exclude("o.email")
            )
        } else {
            String::new()
        };
        sqlx::query_as::<_, PaymentRow>(&format!(
            r"SELECT id, order_id, method, amount, status, created_at FROM (
                SELECT id, order_id, coin::text AS method, amount, status::text AS status, created_at FROM payments
                UNION ALL
                SELECT id, order_id, 'gocardless' AS method, amount, status, created_at FROM gocardless_payments
                UNION ALL
                SELECT id, order_id, COALESCE(payment_method_type, 'stripe') AS method,
                       amount, status::text AS status, created_at FROM stripe_payments
            ) combined
            {test_exclusion}
            ORDER BY created_at DESC LIMIT $1 OFFSET $2"
        ))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
    }

    /// Total combined payment count (same filter as `list_combined`) for
    /// admin pagination.
    pub async fn count_combined(&self, exclude_test: bool) -> Result<i64, sqlx::Error> {
        let test_exclusion = if exclude_test {
            format!(
                "LEFT JOIN orders o ON o.id = combined.order_id WHERE 1=1{}",
                ecom_core::tenancy::sql_test_email_exclude("o.email")
            )
        } else {
            String::new()
        };
        let (total,): (i64,) = sqlx::query_as(&format!(
            r"SELECT COUNT(*) FROM (
                SELECT id, order_id FROM payments
                UNION ALL
                SELECT id, order_id FROM gocardless_payments
                UNION ALL
                SELECT id, order_id FROM stripe_payments
            ) combined
            {test_exclusion}"
        ))
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    /// List pending combined crypto + `GoCardless` payments.
    pub async fn list_pending_combined(&self) -> Result<Vec<PaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, PaymentRow>(
            r"SELECT id, order_id, method, amount, status, created_at FROM (
                SELECT id, order_id, coin::text AS method, amount, status::text AS status, created_at FROM payments
                WHERE status IN ('pending', 'confirming')
                UNION ALL
                SELECT id, order_id, 'gocardless' AS method, amount, status, created_at FROM gocardless_payments
                WHERE status IN ('pending_submission', 'submitted')
            ) combined ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Aggregate payment statistics across crypto and `GoCardless` payments.
    ///
    /// Two queries (one per table) with `COUNT(*) FILTER` instead of seven
    /// sequential full-table scans — each stat bucket is computed in a single
    /// pass over the table.
    pub async fn stats(&self) -> Result<PaymentStats, sqlx::Error> {
        let (crypto_total, crypto_pending, crypto_confirmed, expired, crypto_completed_amount): (
            i64,
            i64,
            i64,
            i64,
            Decimal,
        ) = sqlx::query_as(
            "SELECT \
                    COUNT(*), \
                    COUNT(*) FILTER (WHERE status IN ('pending', 'confirming')), \
                    COUNT(*) FILTER (WHERE status = 'completed'), \
                    COUNT(*) FILTER (WHERE status = 'expired'), \
                    COALESCE(SUM(amount) FILTER (WHERE status = 'completed'), 0) \
                 FROM payments",
        )
        .fetch_one(&self.pool)
        .await?;

        let (gc_total, gc_pending, gc_confirmed, gc_confirmed_amount): (i64, i64, i64, Decimal) =
            sqlx::query_as(
                "SELECT \
                COUNT(*), \
                COUNT(*) FILTER (WHERE status IN ('pending_submission', 'submitted')), \
                COUNT(*) FILTER (WHERE status = 'confirmed'), \
                COALESCE(SUM(amount) FILTER (WHERE status = 'confirmed'), 0) \
             FROM gocardless_payments",
            )
            .fetch_one(&self.pool)
            .await?;

        Ok(PaymentStats {
            crypto_total,
            crypto_pending,
            crypto_confirmed,
            gc_total,
            gc_pending,
            gc_confirmed,
            expired,
            crypto_completed_amount,
            gc_confirmed_amount,
        })
    }

    // ── Worker methods (called by payment_poller) ────────────────────

    /// Find pending/confirming payments for the poller (oldest first).
    pub async fn find_pending_for_polling(
        &self,
        limit: i64,
    ) -> Result<Vec<PendingPayment>, sqlx::Error> {
        sqlx::query_as::<_, PendingPayment>(
            r"SELECT id, coin::text, payment_address, required_confirmations, expires_at, amount, network
               FROM payments
               WHERE status IN ('pending', 'confirming')
               ORDER BY created_at ASC
               LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Update a payment's confirmations, `tx_hash`, and status.
    ///
    /// Status-guarded: only `pending`/`confirming` rows may be updated by the
    /// poller. A stale poller must never resurrect a terminal state
    /// (`failed`, `expired`, `completed`, `abandoned`); expired rows are
    /// revived exclusively by the post-expiry sweep's atomic claim.
    pub async fn update_confirmation_status(
        &self,
        payment_id: Uuid,
        confirmations: i32,
        tx_hash: Option<&str>,
        status: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE payments SET
               confirmations = $2, tx_hash = COALESCE($3, tx_hash),
               status = $4::payment_status, updated_at = now()
               WHERE id = $1 AND status IN ('pending', 'confirming')",
        )
        .bind(payment_id)
        .bind(confirmations)
        .bind(tx_hash)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Get the required confirmations for a payment.
    pub async fn get_required_confirmations(&self, payment_id: Uuid) -> Result<i32, sqlx::Error> {
        let row: (i32,) =
            sqlx::query_as("SELECT required_confirmations FROM payments WHERE id = $1")
                .bind(payment_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(row.0)
    }

    /// Find payment notification details: `(id, coin, amount, confirmations)`.
    pub async fn find_payment_notification_info(
        &self,
        payment_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Decimal, i32)>(
            r"SELECT p.id, p.coin::text, p.amount, p.confirmations FROM payments p WHERE p.id = $1",
        )
        .bind(payment_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Most recent payment for an order — same tuple shape as
    /// [`Self::find_payment_notification_info`]. Deterministic pick when an
    /// order has several payment attempts (e.g. re-issued addresses).
    pub async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, i32)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Decimal, i32)>(
            r"SELECT p.id, p.coin::text, p.amount, p.confirmations
               FROM payments p WHERE p.order_id = $1
               ORDER BY p.created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// All payments for an order, newest first — admin order-detail view.
    pub async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<PaymentDetailRow>, sqlx::Error> {
        sqlx::query_as::<_, PaymentDetailRow>(
            r"SELECT coin::text, network, amount, status::text, confirmations,
                      required_confirmations, tx_hash, payment_address,
                      exchange_rate, locked_price, confirmed_at, expires_at, created_at
               FROM payments WHERE order_id = $1
               ORDER BY created_at DESC",
        )
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Expire pending/confirming payments past their expiry and return their
    /// order IDs. The `RETURNING` clause makes expiry an atomic claim so only
    /// the worker that transitions a payment can release its reservation.
    pub async fn expire_pending_orders(&self) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r"UPDATE payments SET status = 'expired'::payment_status, updated_at = now()
               WHERE status IN ('pending', 'confirming') AND expires_at < now()
               RETURNING order_id",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Expire pending/confirming payments past their expiry. Returns the count
    /// affected. Prefer [`Self::expire_pending_orders`] when side effects are
    /// required for each expired order.
    pub async fn expire_pending(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE payments SET status = 'expired'::payment_status, updated_at = now()
               WHERE status IN ('pending', 'confirming') AND expires_at < now()",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
