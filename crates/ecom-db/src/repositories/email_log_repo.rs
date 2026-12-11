//! Repository for the `email_log` table.
//!
//! Records every transactional email sent through the system for admin
//! visibility, audit compliance, and debugging.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `email_log` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct EmailLogRow {
    pub id: Uuid,
    pub message_id: Option<String>,
    pub template_name: String,
    pub recipient: String,
    pub subject: String,
    pub order_id: Option<Uuid>,
    pub status: String,
    pub attempts: i32,
    pub error_message: Option<String>,
    pub sent_at: DateTime<Utc>,
    pub metadata: Option<serde_json::Value>,
    /// Rendered HTML body. Omitted from list queries (it can be many KB and
    /// is only needed on the detail view), so `#[sqlx(default)]` tolerates its
    /// absence in `FromRow` decoding.
    #[sqlx(default)]
    pub html_body: Option<String>,
    /// Provider delivery outcome from the Resend webhook: `delivered`,
    /// `bounced`, `complained`, or `delayed`. `None` until an event arrives.
    pub delivery_status: Option<String>,
    /// Bounce diagnostic message accompanying `delivery_status = "bounced"`.
    pub bounce_reason: Option<String>,
}

/// Input for inserting a new email log entry.
#[derive(Debug, Clone)]
pub struct InsertEmailLog {
    pub message_id: Option<String>,
    pub template_name: String,
    pub recipient: String,
    pub subject: String,
    pub order_id: Option<Uuid>,
    pub status: String,
    pub error_message: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub html_body: Option<String>,
}

/// Filters for listing email log entries.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EmailLogFilters {
    pub template: Option<String>,
    pub recipient: Option<String>,
    pub status: Option<String>,
    pub order_id: Option<Uuid>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
    /// Sent-at window (RFC 3339), inclusive.
    #[serde(default)]
    pub from: Option<DateTime<Utc>>,
    /// Sent-at window upper bound (RFC 3339), inclusive.
    #[serde(default)]
    pub to: Option<DateTime<Utc>>,
    /// Exclude internal/test recipients (deployment-configured
    /// `TEST_EMAIL_DOMAINS`) from admin listings.
    #[serde(default)]
    pub exclude_test: Option<bool>,
}

/// Column list shared by INSERT RETURNING and SELECT so the row shape stays
/// in sync.
const EMAIL_LOG_COLUMNS: &str = r"id, message_id, template_name, recipient, subject,
       order_id, status, attempts, error_message, sent_at, metadata, html_body,
       delivery_status, bounce_reason";

/// Column list for list views — everything except `html_body`, which can be
/// many KB of rendered markup per row and is only needed on the detail view.
/// Omitting it keeps admin list queries fast (no bloated rows on the wire).
const EMAIL_LOG_LIST_COLUMNS: &str = r"id, message_id, template_name, recipient, subject,
       order_id, status, attempts, error_message, sent_at, metadata,
       delivery_status, bounce_reason";

/// Repository for email-log database operations.
#[derive(Clone)]
pub struct EmailLogRepo {
    pool: PgPool,
}

impl EmailLogRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Insert a single email log entry. Returns the created row.
    pub async fn insert(&self, input: InsertEmailLog) -> Result<EmailLogRow, sqlx::Error> {
        let query = format!(
            r"INSERT INTO email_log
                   (message_id, template_name, recipient, subject, order_id,
                    status, error_message, metadata, html_body)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
               RETURNING {EMAIL_LOG_COLUMNS}"
        );
        sqlx::query_as::<_, EmailLogRow>(&query)
            .bind(input.message_id)
            .bind(input.template_name)
            .bind(input.recipient)
            .bind(input.subject)
            .bind(input.order_id)
            .bind(input.status)
            .bind(input.error_message)
            .bind(input.metadata)
            .bind(input.html_body)
            .fetch_one(&self.pool)
            .await
    }

    /// Insert multiple email log entries in a single round trip.
    ///
    /// The whole batch is one statement: on failure nothing is written, so
    /// the caller can retry the same entries atomically.
    pub async fn insert_batch(&self, inputs: Vec<InsertEmailLog>) -> Result<(), sqlx::Error> {
        if inputs.is_empty() {
            return Ok(());
        }
        let mut builder = sqlx::QueryBuilder::new(
            r"INSERT INTO email_log
                  (message_id, template_name, recipient, subject, order_id,
                   status, error_message, metadata, html_body)",
        );
        builder.push_values(inputs, |mut row, input| {
            row.push_bind(input.message_id)
                .push_bind(input.template_name)
                .push_bind(input.recipient)
                .push_bind(input.subject)
                .push_bind(input.order_id)
                .push_bind(input.status)
                .push_bind(input.error_message)
                .push_bind(input.metadata)
                .push_bind(input.html_body);
        });
        builder.build().execute(&self.pool).await?;
        Ok(())
    }

    /// Attach a provider delivery outcome to the row matching a provider id.
    ///
    /// `provider_id` is Resend's send-API `id` (stored in `message_id`).
    /// Returns the number of rows updated; 0 means no matching row.
    pub async fn update_delivery_status(
        &self,
        provider_id: &str,
        delivery_status: &str,
        bounce_reason: Option<&str>,
    ) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE email_log
              SET delivery_status = $2, bounce_reason = $3
              WHERE message_id = $1",
        )
        .bind(provider_id)
        .bind(delivery_status)
        .bind(bounce_reason)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Read the recipient recorded for a provider id.
    ///
    /// Resend webhook payloads carry only provider ids, never the address, so
    /// callers that need to act on the recipient (for example suppressing an
    /// address after a bounce) read it back from the row. Returns `None` when
    /// no row matches or the row was pruned.
    pub async fn recipient_for_provider_id(
        &self,
        provider_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar::<_, String>(
            r"SELECT recipient
                FROM email_log
               WHERE message_id = $1
               ORDER BY sent_at DESC
               LIMIT 1",
        )
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// List email log entries with optional filters and pagination.
    pub async fn list(
        &self,
        filters: &EmailLogFilters,
    ) -> Result<(Vec<EmailLogRow>, i64), sqlx::Error> {
        let page = filters.page.unwrap_or(1).max(1);
        let per_page = filters.per_page.unwrap_or(50).min(200);
        let offset = (i64::from(page) - 1) * i64::from(per_page);

        // Build WHERE clause dynamically
        let mut conditions: Vec<String> = Vec::new();
        let mut param_idx = 1u32;

        if filters.template.is_some() {
            conditions.push(format!("template_name = ${param_idx}"));
            param_idx += 1;
        }
        if filters.recipient.is_some() {
            conditions.push(format!("recipient = ${param_idx}"));
            param_idx += 1;
        }
        if filters.status.is_some() {
            conditions.push(format!("status = ${param_idx}"));
            param_idx += 1;
        }
        if filters.order_id.is_some() {
            conditions.push(format!("order_id = ${param_idx}"));
            param_idx += 1;
        }
        if filters.from.is_some() {
            conditions.push(format!("sent_at >= ${param_idx}"));
            param_idx += 1;
        }
        if filters.to.is_some() {
            conditions.push(format!("sent_at <= ${param_idx}"));
            param_idx += 1;
        }
        if filters.exclude_test.unwrap_or(false) {
            conditions.push(ecom_core::tenancy::sql_test_email_conditions("recipient"));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let query = format!(
            r"SELECT {EMAIL_LOG_LIST_COLUMNS}
               FROM email_log
               {where_clause}
               ORDER BY sent_at DESC
               LIMIT ${param_idx} OFFSET ${}",
            param_idx + 1
        );

        let mut q = sqlx::query_as::<_, EmailLogRow>(&query);
        if let Some(ref t) = filters.template {
            q = q.bind(t);
        }
        if let Some(ref r) = filters.recipient {
            q = q.bind(r);
        }
        if let Some(ref s) = filters.status {
            q = q.bind(s);
        }
        if let Some(oid) = filters.order_id {
            q = q.bind(oid);
        }
        if let Some(from) = filters.from {
            q = q.bind(from);
        }
        if let Some(to) = filters.to {
            q = q.bind(to);
        }
        let rows = q
            .bind(i64::from(per_page))
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;

        // Count total
        let count_query = format!("SELECT COUNT(*) FROM email_log {where_clause}");
        let mut cq = sqlx::query_as::<_, (i64,)>(&count_query);
        if let Some(ref t) = filters.template {
            cq = cq.bind(t);
        }
        if let Some(ref r) = filters.recipient {
            cq = cq.bind(r);
        }
        if let Some(ref s) = filters.status {
            cq = cq.bind(s);
        }
        if let Some(oid) = filters.order_id {
            cq = cq.bind(oid);
        }
        if let Some(from) = filters.from {
            cq = cq.bind(from);
        }
        if let Some(to) = filters.to {
            cq = cq.bind(to);
        }
        let (total,) = cq.fetch_one(&self.pool).await?;

        Ok((rows, total))
    }

    /// List all emails for a specific order.
    pub async fn list_by_order(&self, order_id: Uuid) -> Result<Vec<EmailLogRow>, sqlx::Error> {
        let query = format!(
            r"SELECT {EMAIL_LOG_LIST_COLUMNS}
               FROM email_log
               WHERE order_id = $1
               ORDER BY sent_at DESC"
        );
        sqlx::query_as::<_, EmailLogRow>(&query)
            .bind(order_id)
            .fetch_all(&self.pool)
            .await
    }

    /// Find a single email log entry by ID.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<EmailLogRow>, sqlx::Error> {
        let query = format!(r"SELECT {EMAIL_LOG_COLUMNS} FROM email_log WHERE id = $1");
        sqlx::query_as::<_, EmailLogRow>(&query)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Cache a provider-retrieved HTML body without overwriting a local copy.
    pub async fn set_html_body(&self, id: Uuid, html_body: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE email_log SET html_body = $2 WHERE id = $1 AND html_body IS NULL")
            .bind(id)
            .bind(html_body)
            .execute(&self.pool)
            .await
            .map(|_| ())
    }
}
