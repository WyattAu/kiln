use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Full `niftipay_payments` row.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct NiftiPayPaymentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub niftipay_order_id: String,
    pub reference: String,
    pub fiat_amount: Decimal,
    pub fiat_currency: String,
    pub network: String,
    pub asset: String,
    pub status: String,
    pub checkout_url: String,
    pub paid_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Status snapshot used by the public status endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct NiftiPayStatusRow {
    pub status: String,
    pub checkout_url: String,
    pub fiat_amount: Decimal,
    pub fiat_currency: String,
    pub paid_at: Option<DateTime<Utc>>,
}

/// Repository for `niftipay_payments` table operations.
#[derive(Clone)]
pub struct NiftiPayRepo {
    pool: PgPool,
}

impl NiftiPayRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Find an order eligible for a `NiftiPay` payment (must be
    /// `pending_payment`). Returns `(id, order_number, display_total,
    /// display_currency)` when the order is awaiting payment.
    pub async fn find_pending_payment_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, String, Decimal, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Decimal, String)>(
            "SELECT id, order_number, display_total, display_currency
               FROM orders WHERE id = $1 AND status = 'pending_payment'",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a new `NiftiPay` payment row. Returns the new row id.
    ///
    /// Deduplicates per order: any older `pending` rows for the same order
    /// are flipped to `superseded` so status checks can never read a stale
    /// retry row (same indeterminate-row guard as `fena_payments`).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_payment(
        &self,
        order_id: Uuid,
        niftipay_order_id: &str,
        reference: &str,
        fiat_amount: Decimal,
        fiat_currency: &str,
        network: &str,
        asset: &str,
        checkout_url: &str,
    ) -> Result<Uuid, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE niftipay_payments SET status = 'superseded', updated_at = now()
               WHERE order_id = $1 AND status = 'pending'",
        )
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
        let id: Uuid = sqlx::query_scalar(
            r"INSERT INTO niftipay_payments
                 (order_id, niftipay_order_id, reference, fiat_amount, fiat_currency,
                  network, asset, status, checkout_url)
               VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8)
               RETURNING id",
        )
        .bind(order_id)
        .bind(niftipay_order_id)
        .bind(reference)
        .bind(fiat_amount)
        .bind(fiat_currency)
        .bind(network)
        .bind(asset)
        .bind(checkout_url)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// Latest payment row for an order (newest-first — the ONLY row any
    /// status check should trust; historical rows may be stale retries).
    pub async fn latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<NiftiPayPaymentRow>, sqlx::Error> {
        sqlx::query_as::<_, NiftiPayPaymentRow>(
            r"SELECT id, order_id, niftipay_order_id, reference, fiat_amount, fiat_currency,
                     network, asset, status, checkout_url, paid_at, created_at, updated_at
               FROM niftipay_payments WHERE order_id = $1
               ORDER BY created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a payment by the `NiftiPay`-side order id (webhook lookup).
    /// Returns `(id, order_id, status)`.
    pub async fn find_by_niftipay_order_id(
        &self,
        niftipay_order_id: &str,
    ) -> Result<Option<(Uuid, Uuid, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT id, order_id, status FROM niftipay_payments
               WHERE niftipay_order_id = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(niftipay_order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a payment by our merchant reference (webhook fallback —
    /// ramping payloads may carry only the reference). Returns
    /// `(id, order_id, status)`.
    pub async fn find_by_reference(
        &self,
        reference: &str,
    ) -> Result<Option<(Uuid, Uuid, String)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT id, order_id, status FROM niftipay_payments
               WHERE reference = $1 AND status != 'superseded'
               ORDER BY created_at DESC LIMIT 1",
        )
        .bind(reference)
        .fetch_optional(&self.pool)
        .await
    }

    /// Update a payment's status and `paid_at` timestamp.
    pub async fn update_payment_status(
        &self,
        payment_id: Uuid,
        status: &str,
        paid_at: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE niftipay_payments SET status = $1, paid_at = COALESCE($2, paid_at),
                    updated_at = now() WHERE id = $3",
        )
        .bind(status)
        .bind(paid_at)
        .bind(payment_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetch the latest `NiftiPay` payment status for an order.
    pub async fn get_status_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<NiftiPayStatusRow>, sqlx::Error> {
        sqlx::query_as::<_, NiftiPayStatusRow>(
            r"SELECT status, checkout_url, fiat_amount, fiat_currency, paid_at
               FROM niftipay_payments
               WHERE order_id = $1
               ORDER BY created_at DESC
               LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }
}
