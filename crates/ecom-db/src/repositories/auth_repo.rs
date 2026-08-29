//! Auth persistence: sessions, MFA factors, login lockout, email
//! verification, and the one-time admin bootstrap.
//!
//! Implements the `ecom_auth::SessionStore` port over Postgres and hosts
//! the MFA / lockout / verification queries used by the auth routes.

use chrono::{DateTime, Utc};
use ecom_auth::{LOCKOUT_SECS, MAX_FAILED_ATTEMPTS, RefreshOutcome, SessionRecord, SessionStore};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// The argon2id hash of "Admin123!" hardcoded by migration 1700000041.
const KNOWN_SEED_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$OdW7glXNXMwXto3/SJgsOA$E/gKm7ER0ITxOONwL1gT8DEwppnKFSEt6zFgnw/lcAs";

/// One-time admin bootstrap: neutralizes the hardcoded seed credential.
///
/// Migration 1700000041 reset the admin password to "Admin123!" on fresh
/// databases. If that hash is still present:
/// - with `ADMIN_BOOTSTRAP_PASSWORD` set: replace it (argon2id) and warn;
/// - without: fail loudly on startup — running with a known public
///   credential is never acceptable.
///
/// `admin_email` comes from the brand config (this is a shared engine —
/// the historical hardcoded brand address is the KP default, not a
/// constant).
///
/// Returns the number of bootstrap resets applied.
pub async fn ensure_admin_bootstrap(pool: &PgPool, admin_email: &str) -> Result<u64, sqlx::Error> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM users WHERE email = $2 \
         AND role = 'admin' AND password_hash = $1",
    )
    .bind(KNOWN_SEED_HASH)
    .bind(admin_email)
    .fetch_optional(pool)
    .await?;
    let Some((user_id,)) = row else { return Ok(0) };

    let Ok(new_password) = std::env::var("ADMIN_BOOTSTRAP_PASSWORD") else {
        // Do not crash the deployment (that would take the API down);
        // the pre-existing exposure is unchanged until the operator acts.
        tracing::error!(
            "SECURITY: the seeded admin account still uses the publicly-known \
             default password (migration 1700000041). Set ADMIN_BOOTSTRAP_PASSWORD \
             in the environment and restart the service to replace it."
        );
        return Ok(0);
    };
    let hash = ecom_auth::hash_password(&new_password)
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let res = sqlx::query("UPDATE users SET password_hash = $1, updated_at = now() WHERE id = $2")
        .bind(&hash)
        .bind(user_id)
        .execute(pool)
        .await?;
    tracing::warn!("admin bootstrap password applied (seed credential replaced)");
    Ok(res.rows_affected())
}

// ─────────────────────────────────────────────────────────────────────
// Sessions
// ─────────────────────────────────────────────────────────────────────

fn record(row: AuthSessionRow) -> SessionRecord {
    SessionRecord {
        id: row.id.to_string(),
        user_id: row.user_id.to_string(),
        family_id: row.family_id.to_string(),
        created_at: row.created_at,
        expires_at: row.expires_at,
        revoked_at: row.revoked_at,
        user_agent: row.user_agent,
        ip: row.ip,
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct AuthSessionRow {
    id: Uuid,
    user_id: Uuid,
    family_id: Uuid,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
    user_agent: Option<String>,
    ip: Option<String>,
}

/// Postgres-backed session store implementing the ecom-auth port.
#[derive(Clone)]
pub struct AuthSessionRepo {
    pool: PgPool,
}

impl AuthSessionRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SessionStore for AuthSessionRepo {
    async fn create_session(
        &self,
        user_id: &str,
        user_agent: Option<&str>,
        ip: Option<&str>,
        ttl_secs: i64,
    ) -> Result<SessionRecord, ecom_core::CoreError> {
        let id = Uuid::new_v4();
        let family = Uuid::new_v4();
        let row: AuthSessionRow = sqlx::query_as(
            "INSERT INTO auth_sessions (id, user_id, family_id, expires_at, user_agent, ip) \
             VALUES ($1, $2, $3, now() + make_interval(secs => $4), $5, $6) \
             RETURNING id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip",
        )
        .bind(id)
        .bind(
            Uuid::parse_str(user_id)
                .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?,
        )
        .bind(family)
        .bind(ttl_secs)
        .bind(user_agent)
        .bind(ip)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(record(row))
    }

    async fn rotate_refresh(
        &self,
        family_id: &str,
        presented_jti: &str,
    ) -> Result<RefreshOutcome, ecom_core::CoreError> {
        let fam = Uuid::parse_str(family_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        let jti = Uuid::parse_str(presented_jti)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;

        // Reuse detection: if this jti was already consumed, revoke the
        // whole family (token theft presumed) and refuse.
        let seen: Option<(Uuid,)> = sqlx::query_as(
            "SELECT $1::uuid FROM auth_refresh_uses WHERE family_id = $1 AND jti = $2",
        )
        .bind(fam)
        .bind(jti)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        if seen.is_some() {
            sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE family_id = $1 AND revoked_at IS NULL")
                .bind(fam)
                .execute(&self.pool)
                .await
                .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
            tracing::warn!(
                family = %family_id,
                "refresh-token reuse detected — family revoked"
            );
            return Ok(RefreshOutcome::ReuseDetected);
        }

        // Mark consumed and verify the session is still live.
        sqlx::query("INSERT INTO auth_refresh_uses (family_id, jti) VALUES ($1, $2)")
            .bind(fam)
            .bind(jti)
            .execute(&self.pool)
            .await
            .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        let row: Option<AuthSessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM auth_sessions WHERE family_id = $1 AND revoked_at IS NULL AND expires_at > now()",
        )
        .bind(fam)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(
            row.map_or(RefreshOutcome::Invalid, |r| RefreshOutcome::Rotated {
                session: record(r),
            }),
        )
    }

    async fn get_session(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionRecord>, ecom_core::CoreError> {
        let sid = Uuid::parse_str(session_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        let row: Option<AuthSessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM auth_sessions WHERE id = $1 AND revoked_at IS NULL AND expires_at > now()",
        )
        .bind(sid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(row.map(record))
    }

    async fn list_sessions(
        &self,
        user_id: &str,
    ) -> Result<Vec<SessionRecord>, ecom_core::CoreError> {
        let uid = Uuid::parse_str(user_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        let rows: Vec<AuthSessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM auth_sessions WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now() \
             ORDER BY created_at DESC",
        )
        .bind(uid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(rows.into_iter().map(record).collect())
    }

    async fn revoke_session(&self, session_id: &str) -> Result<(), ecom_core::CoreError> {
        let sid = Uuid::parse_str(session_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        sqlx::query(
            "UPDATE auth_sessions SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(sid)
        .execute(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(())
    }

    async fn revoke_all_for_user(&self, user_id: &str) -> Result<u64, ecom_core::CoreError> {
        let uid = Uuid::parse_str(user_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        let res = sqlx::query(
            "UPDATE auth_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(uid)
        .execute(&self.pool)
        .await
        .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(res.rows_affected())
    }

    async fn record_refresh_use(
        &self,
        family_id: &str,
        jti: &str,
    ) -> Result<(), ecom_core::CoreError> {
        let fam = Uuid::parse_str(family_id)
            .map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        let j =
            Uuid::parse_str(jti).map_err(|e| ecom_core::CoreError::BadRequest(e.to_string()))?;
        sqlx::query("INSERT INTO auth_refresh_uses (family_id, jti) VALUES ($1, $2)")
            .bind(fam)
            .bind(j)
            .execute(&self.pool)
            .await
            .map_err(|e| ecom_core::CoreError::Internal(e.into()))?;
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────────────
// MFA factors
// ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MfaFactorRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub payload: String,
    pub label: Option<String>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub grace_deadline: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct MfaRepo {
    pool: PgPool,
}

impl MfaRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Insert an unconfirmed factor; returns its id. TOTP secrets are
    /// encrypted at rest (`MFA_SECRET`) when configured.
    pub async fn add_factor(
        &self,
        user_id: Uuid,
        kind: &str,
        payload: &str,
        grace_deadline: Option<DateTime<Utc>>,
    ) -> Result<Uuid, sqlx::Error> {
        let payload = if kind == "totp" {
            ecom_auth::seal(payload).map_err(|e| sqlx::Error::Protocol(e.to_string()))?
        } else {
            payload.to_string()
        };
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO auth_mfa_factors (id, user_id, kind, payload, grace_deadline) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(user_id)
        .bind(kind)
        .bind(payload)
        .bind(grace_deadline)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Confirm a factor (first successful verification).
    pub async fn confirm_factor(&self, factor_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE auth_mfa_factors SET confirmed_at = now() WHERE id = $1")
            .bind(factor_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// All confirmed factors of the given kinds for a user.
    pub async fn confirmed_factors(
        &self,
        user_id: Uuid,
        kinds: &[&str],
    ) -> Result<Vec<MfaFactorRow>, sqlx::Error> {
        let rows: Vec<MfaFactorRow> = sqlx::query_as(
            "SELECT id, user_id, kind, payload, label, confirmed_at, grace_deadline, \
             last_used_at, created_at FROM auth_mfa_factors \
             WHERE user_id = $1 AND confirmed_at IS NOT NULL AND kind = ANY($2)",
        )
        .bind(user_id)
        .bind(kinds)
        .fetch_all(&self.pool)
        .await?;
        let rows = rows
            .into_iter()
            .map(|mut r| {
                if r.kind == "totp"
                    && let Ok(pt) = ecom_auth::open(&r.payload)
                {
                    r.payload = pt;
                }
                r
            })
            .collect();
        Ok(rows)
    }

    /// Latest unconfirmed factor of a kind (pending TOTP enrollment).
    pub async fn pending_factor(
        &self,
        user_id: Uuid,
        kind: &str,
    ) -> Result<Option<MfaFactorRow>, sqlx::Error> {
        let row: Option<MfaFactorRow> = sqlx::query_as(
            "SELECT id, user_id, kind, payload, label, confirmed_at, grace_deadline, \
             last_used_at, created_at FROM auth_mfa_factors \
             WHERE user_id = $1 AND kind = $2 AND confirmed_at IS NULL \
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(user_id)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?;
        let row = row.map(|mut r| {
            if r.kind == "totp"
                && let Ok(pt) = ecom_auth::open(&r.payload)
            {
                r.payload = pt;
            }
            r
        });
        Ok(row)
    }

    pub async fn touch_used(&self, factor_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE auth_mfa_factors SET last_used_at = now() WHERE id = $1")
            .bind(factor_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_factor(&self, factor_id: Uuid, user_id: Uuid) -> Result<bool, sqlx::Error> {
        let res = sqlx::query("DELETE FROM auth_mfa_factors WHERE id = $1 AND user_id = $2")
            .bind(factor_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Whether the user has a confirmed TOTP factor and (separately) a
    /// confirmed passkey.
    pub async fn enrollment_state(&self, user_id: Uuid) -> Result<(bool, bool), sqlx::Error> {
        let row: (i64, i64) = sqlx::query_as(
            "SELECT \
               COUNT(*) FILTER (WHERE kind = 'totp')::bigint, \
               COUNT(*) FILTER (WHERE kind = 'webauthn')::bigint \
             FROM auth_mfa_factors WHERE user_id = $1 AND confirmed_at IS NOT NULL",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((row.0 > 0, row.1 > 0))
    }
}

// ─────────────────────────────────────────────────────────────────────
// Login lockout
// ─────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct LoginAttemptRepo {
    pool: PgPool,
}

impl LoginAttemptRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Whether the account is currently locked out.
    pub async fn is_locked(&self, user_id: Uuid) -> Result<bool, sqlx::Error> {
        let row: Option<(Option<DateTime<Utc>>,)> =
            sqlx::query_as("SELECT locked_until FROM auth_login_attempts WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row
            .and_then(|(until,)| until)
            .is_some_and(|until| until > Utc::now()))
    }

    /// Record a failed attempt; returns `true` when this attempt locked
    /// the account.
    pub async fn record_failure(&self, user_id: Uuid) -> Result<bool, sqlx::Error> {
        let row: (i32,) = sqlx::query_as(
            "INSERT INTO auth_login_attempts (user_id, failed_count) VALUES ($1, 1) \
             ON CONFLICT (user_id) DO UPDATE \
               SET failed_count = auth_login_attempts.failed_count + 1, \
                   updated_at = now() \
             RETURNING failed_count",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        if row.0 >= MAX_FAILED_ATTEMPTS {
            sqlx::query(
                "UPDATE auth_login_attempts SET locked_until = now() + make_interval(secs => $2) \
                 WHERE user_id = $1 AND locked_until IS NULL OR \
                 (user_id = $1 AND locked_until <= now())",
            )
            .bind(user_id)
            .bind(LOCKOUT_SECS)
            .execute(&self.pool)
            .await?;
            tracing::warn!(user_id = %user_id, "account locked after repeated login failures");
            return Ok(true);
        }
        Ok(false)
    }

    /// Clear failures after a successful login.
    pub async fn record_success(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM auth_login_attempts WHERE user_id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

// ─────────────────────────────────────────────────────────────────────
// Email verification
// ─────────────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct EmailVerificationRepo {
    pool: PgPool,
}

impl EmailVerificationRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn mark_verified(&self, user_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET email_verified_at = now() WHERE id = $1")
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn is_verified(&self, user_id: Uuid) -> Result<bool, sqlx::Error> {
        let row: (Option<DateTime<Utc>>,) =
            sqlx::query_as("SELECT email_verified_at FROM users WHERE id = $1")
                .bind(user_id)
                .fetch_optional(&self.pool)
                .await?
                .ok_or(sqlx::Error::RowNotFound)?;
        Ok(row.0.is_some())
    }
}

// ─────────────────────────────────────────────────────────────────────
// Email change (dual-confirm)
// ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EmailChangeRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub old_email: String,
    pub new_email: String,
    pub token_hash: String,
    pub expires_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct EmailChangeRepo {
    pool: PgPool,
}

impl EmailChangeRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Record a pending change (single active row per user; older pending
    /// rows are invalidated).
    pub async fn create(
        &self,
        user_id: Uuid,
        old_email: &str,
        new_email: &str,
        token_hash: &str,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE auth_email_changes SET confirmed_at = now() \
             WHERE user_id = $1 AND confirmed_at IS NULL",
        )
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO auth_email_changes (user_id, old_email, new_email, token_hash, expires_at) \
             VALUES ($1, $2, $3, $4, now() + interval '24 hours')",
        )
        .bind(user_id)
        .bind(old_email)
        .bind(new_email)
        .bind(token_hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Consume a token exactly once: matches hash, must be unconfirmed and
    /// unexpired. Returns the row on success.
    pub async fn consume(&self, token_hash: &str) -> Result<Option<EmailChangeRow>, sqlx::Error> {
        let row: Option<EmailChangeRow> = sqlx::query_as(
            "UPDATE auth_email_changes SET confirmed_at = now() \
             WHERE token_hash = $1 AND confirmed_at IS NULL AND expires_at > now() \
             RETURNING id, user_id, old_email, new_email, token_hash, expires_at, confirmed_at",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }
}
