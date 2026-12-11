use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the users table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    pub id: Uuid,
    pub email: String,
    pub password_hash: String,
    pub role: String,
    pub first_name: String,
    pub last_name: String,
    pub email_verified_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Vendor scoping for marketplace staff (None = unscoped/customer).
    pub vendor_id: Option<Uuid>,
}

/// Repository for user database operations.
#[derive(Clone)]
pub struct UserRepo {
    pool: PgPool,
}

impl UserRepo {
    /// Create a new user repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Find a user by email address (case-insensitive).
    ///
    /// Follow-up migration (do not create here): add a functional index so the
    /// `LOWER(email)` comparison can use it without a full table scan:
    /// `CREATE UNIQUE INDEX CONCURRENTLY users_email_lower_idx ON users (LOWER(email));`
    pub async fn find_by_email(&self, email: &str) -> Result<Option<UserRow>, sqlx::Error> {
        sqlx::query_as::<_, UserRow>(
            r"SELECT id, email, password_hash, role::text, first_name, last_name, email_verified_at, created_at, updated_at, vendor_id
               FROM users WHERE LOWER(email) = LOWER($1)",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await
    }

    /// Create a new user.
    pub async fn create(
        &self,
        email: &str,
        password_hash: &str,
        role: &str,
        first_name: &str,
        last_name: &str,
    ) -> Result<UserRow, sqlx::Error> {
        sqlx::query_as::<_, UserRow>(
            r"INSERT INTO users (email, password_hash, role, first_name, last_name)
               VALUES ($1, $2, $3::user_role, $4, $5)
               RETURNING id, email, password_hash, role::text, first_name, last_name, email_verified_at, created_at, updated_at, vendor_id",
        )
        .bind(email)
        .bind(password_hash)
        .bind(role)
        .bind(first_name)
        .bind(last_name)
        .fetch_one(&self.pool)
        .await
    }

    /// Create a vendor-staff account bound to a marketplace vendor.
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error` (unique violation on duplicate email).
    pub async fn create_vendor_staff(
        &self,
        email: &str,
        password_hash: &str,
        vendor_id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<UserRow, sqlx::Error> {
        sqlx::query_as::<_, UserRow>(
            r"INSERT INTO users (email, password_hash, role, vendor_id, first_name, last_name)
               VALUES ($1, $2, 'vendor_staff', $3, $4, $5)
               RETURNING id, email, password_hash, role::text, first_name, last_name,
                         email_verified_at, created_at, updated_at, vendor_id",
        )
        .bind(email)
        .bind(password_hash)
        .bind(vendor_id)
        .bind(first_name)
        .bind(last_name)
        .fetch_one(&self.pool)
        .await
    }

    /// Update the user's last login timestamp.
    pub async fn update_last_login(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET updated_at = now() WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Find a user by ID.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<UserRow>, sqlx::Error> {
        sqlx::query_as::<_, UserRow>(
            r"SELECT id, email, password_hash, role::text, first_name, last_name, email_verified_at, created_at, updated_at, vendor_id
               FROM users WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Update profile names. Email changes go through the dual-confirm
    /// email-change flow (`auth_repo`) — they can never bypass re-verification.
    pub async fn update_profile(
        &self,
        id: Uuid,
        first_name: &str,
        last_name: &str,
    ) -> Result<UserRow, sqlx::Error> {
        sqlx::query_as::<_, UserRow>(
            r"UPDATE users SET first_name = $2, last_name = $3, updated_at = now()
               WHERE id = $1
               RETURNING id, email, password_hash, role::text, first_name, last_name, email_verified_at, created_at, updated_at, vendor_id",
        )
        .bind(id)
        .bind(first_name)
        .bind(last_name)
        .fetch_one(&self.pool)
        .await
    }

    /// Set a user's email and clear their verification state (email-change
    /// confirm path — the new address starts unverified until re-confirmed).
    pub async fn update_email(&self, id: Uuid, new_email: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET email = $2, email_verified_at = NULL, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(new_email)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Update a user's password hash.
    pub async fn update_password(&self, id: Uuid, password_hash: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET password_hash = $1, updated_at = now() WHERE id = $2")
            .bind(password_hash)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Find all user IDs matching an email address (GDPR erasure lookup, case-insensitive).
    pub async fn find_ids_by_email(&self, email: &str) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT id FROM users WHERE LOWER(email) = LOWER($1)")
            .bind(email)
            .fetch_all(&self.pool)
            .await
    }

    /// Anonymize user accounts matching an email (GDPR right-to-erasure).
    ///
    /// Replaces `email`, `first_name`, `last_name`, and `password_hash` with
    /// redaction markers.
    pub async fn anonymize_by_email(
        &self,
        anonymized_email: &str,
        email: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE users SET
                email = $1,
                first_name = 'Redacted',
                last_name = 'Redacted',
                password_hash = 'REDACTED'
             WHERE email = $2",
        )
        .bind(anonymized_email)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

use ecom_core::ids::UserId;

impl UserRow {
    /// Type-safe user ID accessor.
    #[must_use]
    pub const fn typed_id(&self) -> UserId {
        UserId::from_uuid(self.id)
    }
}
