use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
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

    /// Find the active shipping zone for a country code.
    ///
    /// Returns `(id, name, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)`.
    pub async fn find_zone_for_country(
        &self,
        country: &str,
    ) -> Result<Option<(Uuid, String, Decimal, Decimal, i32, i32)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, base_rate, per_kg_rate, estimated_days_min, estimated_days_max
             FROM shipping_zones
             WHERE is_active = true AND countries ? $1",
        )
        .bind(country)
        .fetch_optional(&self.pool)
        .await
    }

    /// List active shipping methods for a zone (including method id).
    ///
    /// Returns `(id, name, carrier, rate_multiplier, tracking_url_template)` tuples.
    pub async fn list_zone_methods_with_id(
        &self,
        zone_id: Uuid,
    ) -> Result<Vec<(Uuid, String, String, Decimal, Option<String>)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, carrier, rate_multiplier, tracking_url_template
             FROM shipping_methods
             WHERE zone_id = $1 AND is_active = true
             ORDER BY name",
        )
        .bind(zone_id)
        .fetch_all(&self.pool)
        .await
    }

    /// List active shipping methods for a zone (name/carrier only).
    ///
    /// Returns `(name, carrier, rate_multiplier, tracking_url_template)` tuples.
    pub async fn list_zone_methods(
        &self,
        zone_id: Uuid,
    ) -> Result<Vec<(String, String, Decimal, Option<String>)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT name, carrier, rate_multiplier, tracking_url_template
             FROM shipping_methods
             WHERE zone_id = $1 AND is_active = true
             ORDER BY name",
        )
        .bind(zone_id)
        .fetch_all(&self.pool)
        .await
    }

    /// List all active shipping zones.
    ///
    /// Returns `(id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max)`.
    pub async fn list_active_zones(
        &self,
    ) -> Result<Vec<(Uuid, String, serde_json::Value, Decimal, Decimal, i32, i32)>, sqlx::Error>
    {
        sqlx::query_as(
            "SELECT id, name, countries, base_rate, per_kg_rate, estimated_days_min, estimated_days_max
                 FROM shipping_zones
                 WHERE is_active = true
                 ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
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
    pub async fn mark_order_shipped(&self, order_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE orders SET status = 'shipped', updated_at = now() WHERE id = $1")
            .bind(order_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Fetch order contact details `(order_number, email, first_name)` for shipping notifications.
    pub async fn find_order_contact_info(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(String, String, String)>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT order_number, email, first_name FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }
}
