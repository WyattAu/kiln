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
/// in `UserRepo`.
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

    /// Delete all auth sessions for a user (GDPR erasure) — session rows
    /// carry user-agent + IP metadata.
    pub async fn delete_auth_sessions_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM auth_sessions WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete MFA factors for a user (GDPR erasure) — TOTP secrets,
    /// `WebAuthn` credentials, recovery-code hashes.
    pub async fn delete_mfa_factors_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM auth_mfa_factors WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete login-attempt rows for a user (GDPR erasure) — they retain
    /// failure counts and (historically) IPs.
    pub async fn delete_login_attempts_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM auth_login_attempts WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Delete visitor↔customer identity links for a user (GDPR erasure).
    ///
    /// Attribution is user-attributable only through `customer_id` (the
    /// table's other key, `email_key`, is a salted hash with no user join
    /// by design); `user_id` never existed on this table — erasure has
    /// been failing with 42703 since this method shipped.
    pub async fn delete_identity_links_by_user(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM analytics_identity_links WHERE customer_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Hash-replace the email evidence in consent receipts (GDPR erasure).
    ///
    /// The receipts themselves are legal evidence and are retained, but the
    /// direct identifier is replaced with a salted SHA-256 so the trail can
    /// no longer be joined to the person without the salt (held in
    /// `MFA_SECRET`-adjacent server config).
    pub async fn pseudonymize_consent_receipts(
        &self,
        email: &str,
        hashed: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE consent_receipts SET email = $2 WHERE email = $1")
            .bind(email)
            .bind(hashed)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Record a durable GDPR operation in `gdpr_audit` (append-only).
    ///
    /// `subject_hash` is a salted hash of the erased identifier so the
    /// operation trail survives the erasure itself without re-identifying
    /// the subject.
    pub async fn record_gdpr_audit(
        &self,
        subject_hash: &str,
        operation: &str,
        actor: &str,
        details: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO gdpr_audit (id, subject_hash, operation, actor, details) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::now_v7())
        .bind(subject_hash)
        .bind(operation)
        .bind(actor)
        .bind(details)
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

    /// Delete processed webhook receipts older than 180 days.
    ///
    /// The receipt ledger (cycle 2/3 iterations 3-5) is the audit trail for
    /// payment webhooks, so it keeps a far longer window than the 30-day
    /// email outbox. Only *processed* rows are eligible: an unprocessed
    /// claim is an in-flight delivery, and deleting one would let a replay
    /// through.
    pub async fn delete_old_webhook_events(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "DELETE FROM webhook_events
              WHERE processed_at IS NOT NULL
                AND processed_at < now() - INTERVAL '180 days'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Idempotency claims older than 7 days: the retry window the docs
    /// publish has closed (Stripe documents >=24h; Adyen 7-14; IETF
    /// idempotency-key draft-07 s2.3 requires the window be published),
    /// so the row no longer protects anything — it only blocks the key
    /// forever. Unlike the webhook ledger above there is no
    /// processed-only filter, deliberately: an unprocessed 7-day-old
    /// claim is not a delivery in flight, it is a dead claimant, and
    /// keeping it converts a retention sweep into a permanent key lock.
    pub async fn delete_expired_order_idempotency(&self) -> Result<u64, sqlx::Error> {
        let result = sqlx::query(
            "DELETE FROM order_idempotency
              WHERE created_at < now() - INTERVAL '7 days'",
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
    // data must be exportable. Historic export was orders + addresses only.

    /// Auth sessions (device list: user agents, IPs, timestamps).
    pub async fn list_sessions_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT user_agent, ip AS ip_address, created_at, revoked_at
                   FROM auth_sessions WHERE user_id = $1
                 ORDER BY created_at DESC
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Login attempts / lockout history.
    pub async fn list_login_attempts_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT failed_count, locked_until, updated_at
                   FROM auth_login_attempts WHERE user_id = $1
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Email-change request history (old/new addresses, confirmations).
    pub async fn list_email_changes_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT new_email, created_at AS requested_at, confirmed_at, expires_at
                   FROM auth_email_changes WHERE user_id = $1
                 ORDER BY created_at DESC
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Store-credit ledger.
    pub async fn list_credit_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT amount, balance_after, reason, order_id, refund_id, note, created_at
                   FROM store_credit_transactions WHERE user_id = $1
                 ORDER BY created_at DESC
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Product reviews authored by the user.
    pub async fn list_reviews_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT rating, title, body, verified_purchase, created_at
                   FROM product_reviews WHERE user_id = $1
                 ORDER BY created_at DESC
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Wishlist contents.
    pub async fn list_wishlist_by_user(
        &self,
        user_id: Uuid,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT product_id, created_at
                   FROM wishlists WHERE user_id = $1
                 ORDER BY created_at DESC
               ) t",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
    }

    /// Transactional email log (subjects + timestamps; bodies excluded to
    /// keep the export bounded, delivery status included).
    pub async fn list_email_log_by_email(
        &self,
        email: &str,
    ) -> Result<serde_json::Value, sqlx::Error> {
        sqlx::query_scalar::<_, serde_json::Value>(
            r"SELECT COALESCE(json_agg(t), '[]'::json) FROM (
                 SELECT subject, template_name, status, sent_at AS created_at
                   FROM email_log WHERE recipient = $1
                 ORDER BY sent_at DESC LIMIT 500
               ) t",
        )
        .bind(email)
        .fetch_one(&self.pool)
        .await
    }

    // ── B3: erasure completeness for email_log ──

    /// Anonymize the transactional email log for an email on erasure.
    /// Recipient is irreversibly hashed (matching the order-anonymization
    /// scheme) so delivery history remains queryable without PII.
    pub async fn anonymize_email_log_by_email(&self, email: &str) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r"UPDATE email_log
                  SET recipient = 'sha256:' || encode(digest($1, 'sha256'), 'hex')
                WHERE recipient = $1",
        )
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Purge email-log bodies older than 12 months (retention job).
    /// Recipient metadata is kept (hashed by the anonymizer); the rendered
    /// HTML (full invoice PII) is the sensitive payload and is dropped.
    /// Retention clock is `sent_at` — the only timestamp this table has;
    /// the previous `created_at` predicate failed with 42703 every run.
    pub async fn purge_email_log_bodies(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r"UPDATE email_log
                  SET html_body = NULL
                WHERE sent_at < now() - INTERVAL '12 months'
                  AND html_body IS NOT NULL",
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }
}
