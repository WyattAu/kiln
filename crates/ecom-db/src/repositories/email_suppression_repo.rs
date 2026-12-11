//! Email-level marketing suppression (one-click unsubscribe).

use sqlx::PgPool;

/// Repository for one-click marketing opt-out rows.
///
/// Consulted by the abandoned-cart and reorder-reminder workers before
/// sending, and written by `GET /api/v1/emails/unsubscribe`.
#[derive(Clone)]
pub struct EmailSuppressionRepo {
    pool: PgPool,
}

impl EmailSuppressionRepo {
    /// Create a new email suppression repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Record an opt-out for the given email address (idempotent).
    ///
    /// The address is trimmed and lowercased here so every writer (the
    /// unsubscribe link and the Resend bounce/complaint webhook) stores one
    /// canonical form. Readers compare case-insensitively, so a stored
    /// `jane@example.com` excludes `Jane@Example.com` too.
    pub async fn suppress(&self, email: &str) -> Result<(), sqlx::Error> {
        let normalized = email.trim().to_lowercase();
        if normalized.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO email_suppressions (email) VALUES ($1) ON CONFLICT (email) DO NOTHING",
        )
        .bind(&normalized)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }
}
