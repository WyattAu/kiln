//! Repository for the `purchase_orders` table (B2B purchase order + invoice system).
//!
//! Each row represents a single business-to-business purchase order with
//! company info, net terms, and a lifecycle status (`pending` → `approved`
//! or `rejected` → `invoiced` → `paid`). Optional links to an underlying
//! `orders(id)` row let a PO be tied to an actual placed order.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `purchase_orders` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PurchaseOrderRow {
    pub id: Uuid,
    pub po_number: String,
    pub user_id: Option<Uuid>,
    pub company_name: String,
    pub company_email: String,
    pub company_address: Option<String>,
    pub vat_number: Option<String>,
    pub order_id: Option<Uuid>,
    pub net_terms_days: i32,
    pub status: String,
    pub total_amount: Decimal,
    pub currency: String,
    pub notes: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a new purchase order.
#[derive(Debug, Deserialize)]
pub struct CreatePurchaseOrder {
    pub po_number: String,
    pub user_id: Option<Uuid>,
    pub company_name: String,
    pub company_email: String,
    pub company_address: Option<String>,
    pub vat_number: Option<String>,
    pub order_id: Option<Uuid>,
    #[serde(default = "default_net_terms")]
    pub net_terms_days: i32,
    pub total_amount: Decimal,
    #[serde(default = "default_currency")]
    pub currency: String,
    pub notes: Option<String>,
}

const fn default_net_terms() -> i32 {
    30
}

fn default_currency() -> String {
    "GBP".to_string()
}

/// Repository for `purchase_orders` database operations.
#[derive(Clone)]
pub struct PurchaseOrderRepo {
    pool: PgPool,
}

impl PurchaseOrderRepo {
    /// Create a new purchase order repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a new purchase order.
    pub async fn create(
        &self,
        input: CreatePurchaseOrder,
    ) -> Result<PurchaseOrderRow, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"INSERT INTO purchase_orders
                  (po_number, user_id, company_name, company_email, company_address,
                   vat_number, order_id, net_terms_days, total_amount, currency, notes)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
               RETURNING id, po_number, user_id, company_name, company_email, company_address,
                         vat_number, order_id, net_terms_days, status, total_amount, currency,
                         notes, created_at, updated_at",
        )
        .bind(input.po_number)
        .bind(input.user_id)
        .bind(input.company_name)
        .bind(input.company_email)
        .bind(input.company_address)
        .bind(input.vat_number)
        .bind(input.order_id)
        .bind(input.net_terms_days)
        .bind(input.total_amount)
        .bind(input.currency)
        .bind(input.notes)
        .fetch_one(&self.pool)
        .await
    }

    /// Find a purchase order by its primary key.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<PurchaseOrderRow>, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"SELECT id, po_number, user_id, company_name, company_email, company_address,
                      vat_number, order_id, net_terms_days, status, total_amount, currency,
                      notes, created_at, updated_at
               FROM purchase_orders WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a purchase order by its human-readable PO number.
    pub async fn find_by_po_number(
        &self,
        po_number: &str,
    ) -> Result<Option<PurchaseOrderRow>, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"SELECT id, po_number, user_id, company_name, company_email, company_address,
                      vat_number, order_id, net_terms_days, status, total_amount, currency,
                      notes, created_at, updated_at
               FROM purchase_orders WHERE po_number = $1",
        )
        .bind(po_number)
        .fetch_optional(&self.pool)
        .await
    }

    /// List purchase orders by status with pagination.
    ///
    /// Returns `(rows, total_count)` so callers can render pagination metadata.
    pub async fn list_by_status(
        &self,
        status: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<PurchaseOrderRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, PurchaseOrderRow>(
            r"SELECT id, po_number, user_id, company_name, company_email, company_address,
                      vat_number, order_id, net_terms_days, status, total_amount, currency,
                      notes, created_at, updated_at
               FROM purchase_orders WHERE status = $1
               ORDER BY created_at DESC
               LIMIT $2 OFFSET $3",
        )
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM purchase_orders WHERE status = $1")
                .bind(status)
                .fetch_one(&self.pool)
                .await?;

        Ok((rows, count.0))
    }

    /// List all purchase orders for a given user.
    pub async fn list_by_user(&self, user_id: Uuid) -> Result<Vec<PurchaseOrderRow>, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"SELECT id, po_number, user_id, company_name, company_email, company_address,
                      vat_number, order_id, net_terms_days, status, total_amount, currency,
                      notes, created_at, updated_at
               FROM purchase_orders WHERE user_id = $1
               ORDER BY created_at DESC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Update the lifecycle status of a purchase order.
    pub async fn update_status(
        &self,
        id: Uuid,
        status: &str,
    ) -> Result<PurchaseOrderRow, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"UPDATE purchase_orders SET status = $2, updated_at = NOW() WHERE id = $1
               RETURNING id, po_number, user_id, company_name, company_email, company_address,
                         vat_number, order_id, net_terms_days, status, total_amount, currency,
                         notes, created_at, updated_at",
        )
        .bind(id)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    /// List all purchase orders in `pending` status.
    ///
    /// Used by the invoice generation worker to find POs ready for invoicing.
    pub async fn list_pending(&self) -> Result<Vec<PurchaseOrderRow>, sqlx::Error> {
        sqlx::query_as::<_, PurchaseOrderRow>(
            r"SELECT id, po_number, user_id, company_name, company_email, company_address,
                      vat_number, order_id, net_terms_days, status, total_amount, currency,
                      notes, created_at, updated_at
               FROM purchase_orders WHERE status = 'pending'
               ORDER BY created_at ASC",
        )
        .fetch_all(&self.pool)
        .await
    }
}
