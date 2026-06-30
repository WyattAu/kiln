use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Slim order row used for GDPR data export and order history lookups.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct OrderBasicRow {
    pub id: Uuid,
    pub order_number: String,
    pub status: String,
    pub total: Decimal,
    pub created_at: DateTime<Utc>,
}

/// Slim address row used for GDPR data export (no user/id columns).
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct AddressBasicRow {
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub county: Option<String>,
    pub postcode: String,
    pub country: String,
}

/// Repository for GDPR data export and right-to-erasure operations.
///
/// Cross-cuts several tables: `orders`, `addresses`, `refresh_tokens`,
/// `audit_logs`, and `notification_queue`. User-account anonymization lives
/// in [`crate::user_repo::UserRepo`].
#[derive(Clone)]
pub struct GdprRepo {
    pool: PgPool,
}

impl GdprRepo {
    /// Create a new GDPR repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List basic order data for an email (data export, unordered).
    pub async fn list_orders_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<OrderBasicRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderBasicRow>(
            "SELECT id, order_number, status::text, total, created_at FROM orders WHERE email = $1",
        )
        .bind(email)
        .fetch_all(&self.pool)
        .await
    }

    /// List basic order data for an email, newest first (order history).
    pub async fn list_order_history_by_email(
        &self,
        email: &str,
    ) -> Result<Vec<OrderBasicRow>, sqlx::Error> {
        sqlx::query_as::<_, OrderBasicRow>(
            "SELECT id, order_number, status::text, total, created_at FROM orders WHERE email = $1 ORDER BY created_at DESC",
        )
        .bind(email)
        .fetch_all(&self.pool)
        .await
    }

    /// List addresses for the user(s) matching an email (data export).
    pub async fn list_addresses_by_user_email(
        &self,
        email: &str,
    ) -> Result<Vec<AddressBasicRow>, sqlx::Error> {
        sqlx::query_as::<_, AddressBasicRow>(
            "SELECT line1, line2, city, county, postcode, country FROM addresses WHERE user_id IN (SELECT id FROM users WHERE email = $1)",
        )
        .bind(email)
        .fetch_all(&self.pool)
        .await
    }

    /// Anonymize all orders matching an email (GDPR erasure).
    pub async fn anonymize_orders_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE orders SET
                email = $1,
                first_name = 'Redacted',
                last_name = 'Redacted',
                phone = NULL,
                notes = NULL,
                shipping_address = NULL,
                billing_address = NULL,
                customer_email = NULL,
                customer_name = NULL,
                customer_address = NULL
             WHERE email = $2",
        )
        .bind(anonymized_email)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Anonymize all addresses for a user (GDPR erasure).
    pub async fn anonymize_addresses_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE addresses SET
                label = 'Redacted',
                line1 = 'Redacted',
                line2 = NULL,
                city = 'Redacted',
                county = NULL,
                postcode = '00000',
                country = 'XX'
             WHERE user_id = $1",
        )
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete refresh tokens for a user (GDPR erasure).
    pub async fn delete_refresh_tokens_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM refresh_tokens WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Null out audit log user references for a user (GDPR erasure).
    pub async fn anonymize_audit_logs_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE audit_logs SET user_id = NULL WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Anonymize notification queue entries for an email (GDPR erasure).
    pub async fn anonymize_notifications_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE notification_queue SET
                recipient = $1,
                subject = 'Redacted',
                body = 'Redacted'
             WHERE recipient = $2",
        )
        .bind(anonymized_email)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ── Worker methods (called by data_retention) ────────────────────

    /// Delete notification queue entries older than 30 days. Returns the count deleted.
    pub async fn delete_old_notification_queue_entries(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "DELETE FROM notification_queue WHERE created_at < now() - INTERVAL '30 days'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
