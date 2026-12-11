use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `shipping_claims` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ShippingClaimRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub claim_type: String,
    pub status: String,
    pub requested_remedy: Option<String>,
    pub remedy: Option<String>,
    pub business_days_delayed: Option<i32>,
    pub delay_threshold_bd: Option<i32>,
    pub claim_date: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolution_note: Option<String>,
    pub created_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Repository for shipping-claims database operations.
#[derive(Clone)]
pub struct ClaimRepo {
    pool: PgPool,
}

impl ClaimRepo {
    /// Create a new claim repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Column list shared by every `SELECT` / `RETURNING` clause so all
    /// [`ShippingClaimRow`] fields are populated consistently.
    const COLUMNS: &'static str = r"id, order_id, claim_type, status::text,
            requested_remedy, remedy, business_days_delayed, delay_threshold_bd,
            claim_date, resolved_at, resolution_note, created_by, created_at, updated_at";

    /// List claims, optionally filtered by status.
    pub async fn list(&self, status: Option<&str>) -> Result<Vec<ShippingClaimRow>, sqlx::Error> {
        match status {
            Some(s) => {
                sqlx::query_as::<_, ShippingClaimRow>(&format!(
                    r"SELECT {} FROM shipping_claims WHERE status = $1
                   ORDER BY claim_date DESC",
                    Self::COLUMNS
                ))
                .bind(s)
                .fetch_all(&self.pool)
                .await
            }
            None => {
                sqlx::query_as::<_, ShippingClaimRow>(&format!(
                    r"SELECT {} FROM shipping_claims ORDER BY claim_date DESC",
                    Self::COLUMNS
                ))
                .fetch_all(&self.pool)
                .await
            }
        }
    }

    /// List claims for a specific order.
    pub async fn list_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Vec<ShippingClaimRow>, sqlx::Error> {
        sqlx::query_as::<_, ShippingClaimRow>(&format!(
            r"SELECT {} FROM shipping_claims WHERE order_id = $1 ORDER BY claim_date DESC",
            Self::COLUMNS
        ))
        .bind(order_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Find a single claim by id.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<ShippingClaimRow>, sqlx::Error> {
        sqlx::query_as::<_, ShippingClaimRow>(&format!(
            r"SELECT {} FROM shipping_claims WHERE id = $1",
            Self::COLUMNS
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Open a new claim for an order.
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        order_id: Uuid,
        claim_type: &str,
        requested_remedy: Option<&str>,
        business_days_delayed: i32,
        delay_threshold_bd: i32,
        created_by: &str,
    ) -> Result<ShippingClaimRow, sqlx::Error> {
        sqlx::query_as::<_, ShippingClaimRow>(&format!(
            r"INSERT INTO shipping_claims
                 (order_id, claim_type, status, requested_remedy,
                  business_days_delayed, delay_threshold_bd, created_by)
             VALUES ($1, $2, 'open', $3, $4, $5, $6)
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(order_id)
        .bind(claim_type)
        .bind(requested_remedy)
        .bind(business_days_delayed)
        .bind(delay_threshold_bd)
        .bind(created_by)
        .fetch_one(&self.pool)
        .await
    }

    /// Resolve an open claim with the executed remedy (`refund`|`reship`|`denied`).
    pub async fn resolve(
        &self,
        id: Uuid,
        remedy: &str,
        resolution_note: Option<&str>,
        resolved_by: &str,
    ) -> Result<Option<ShippingClaimRow>, sqlx::Error> {
        sqlx::query_as::<_, ShippingClaimRow>(&format!(
            r"UPDATE shipping_claims SET
                 status = CASE WHEN $2 = 'denied' THEN 'denied' ELSE 'resolved' END,
                 remedy = $2,
                 resolution_note = $3,
                 resolved_at = now(),
                 created_by = COALESCE(created_by, $4),
                 updated_at = now()
             WHERE id = $1 AND status = 'open'
             RETURNING {}",
            Self::COLUMNS
        ))
        .bind(id)
        .bind(remedy)
        .bind(resolution_note)
        .bind(resolved_by)
        .fetch_optional(&self.pool)
        .await
    }

    /// Count open claims for an order (used to prevent duplicate open claims).
    pub async fn count_open_for_order(&self, order_id: Uuid) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r"SELECT COUNT(*) FROM shipping_claims
               WHERE order_id = $1 AND status = 'open'",
        )
        .bind(order_id)
        .fetch_one(&self.pool)
        .await
    }
}
