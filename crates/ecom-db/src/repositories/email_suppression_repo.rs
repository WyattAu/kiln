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
    pub async fn suppress(&self, email: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO email_suppressions (email) VALUES ($1) ON CONFLICT (email) DO NOTHING",
        )
        .bind(email)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    /// Whether the given email address has opted out of marketing emails.
    pub async fn is_suppressed(&self, email: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM email_suppressions WHERE email = $1)",
        )
        .bind(email)
        .fetch_one(&self.pool)
        .await
    }
}
