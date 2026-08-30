use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `shipments` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ShipmentRow {
    pub id: Uuid,
    pub order_id: Uuid,
    pub carrier: String,
    pub tracking_number: Option<String>,
    pub tracking_url: Option<String>,
    pub label_url: Option<String>,
    pub status: String,
    pub shipped_at: Option<DateTime<Utc>>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Repository for shipping zone, method, and shipment database operations.
#[derive(Clone)]
pub struct ShippingRepo {
    pool: PgPool,
}

impl ShippingRepo {
    /// Create a new shipping repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a shipment record with `label_created` status.
    pub async fn create_shipment(
        &self,
        order_id: Uuid,
        carrier: &str,
        tracking_number: &str,
        tracking_url: &str,
    ) -> Result<ShipmentRow, sqlx::Error> {
        sqlx::query_as::<_, ShipmentRow>(
            r"INSERT INTO shipments (order_id, carrier, tracking_number, tracking_url, status, shipped_at)
               VALUES ($1, $2::carrier, $3, $4, 'label_created', now())
               RETURNING id, order_id, carrier::text, tracking_number, tracking_url, label_url,
                         status::text, shipped_at, delivered_at, created_at, updated_at",
        )
        .bind(order_id)
        .bind(carrier)
        .bind(tracking_number)
        .bind(tracking_url)
        .fetch_one(&self.pool)
        .await
    }

    /// Mark an order's status as `shipped`.
    ///
    /// CAS-guarded: only transitions from `paid`/`processing`. Returns
    /// `false` when another path already moved the order — the caller
    /// decides whether that is an error (previously this was a raw
    /// UPDATE that silently overwrote ANY status, including
    /// `cancelled` and `refunded`).
    pub async fn mark_order_shipped(&self, order_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE orders SET status = 'shipped', updated_at = now() \
             WHERE id = $1 AND status IN ('paid', 'processing')",
        )
        .bind(order_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Most recent shipment for an order — admin order-detail view.
    pub async fn find_latest_by_order(
        &self,
        order_id: Uuid,
    ) -> Result<Option<ShipmentRow>, sqlx::Error> {
        sqlx::query_as::<_, ShipmentRow>(
            r"SELECT id, order_id, carrier::text, tracking_number, tracking_url, label_url,
                      status::text, shipped_at, delivered_at, created_at, updated_at
               FROM shipments WHERE order_id = $1
               ORDER BY created_at DESC LIMIT 1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Fetch order contact details `(order_number, email, first_name, locale, order_token)` for shipping notifications.
    pub async fn find_order_contact_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String, String, String)>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, String, String, String)>(
            "SELECT order_number, email, first_name, locale, secure_token FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }
}
