//! Postgres adapter implementing the kp-auth port traits.
//!
//! Requires the `postgres` feature. Expects the `ecom-auth` schema
//! (`auth_sessions`, `auth_refresh_uses`, `users` tables) — the same
//! schema used by the Kingston Peptides production deployment.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::port::{
    IdentityProvider, RefreshOutcome, SessionRecord, SessionStore, StorageError, UserIdentity,
};
use crate::tokens::Claims;

/// Postgres-backed session store using the `auth_sessions` schema.
#[derive(Clone)]
pub struct PgSessionStore {
    pool: sqlx::PgPool,
}

/// Row shape for session queries.
type SessionRow = (
    Uuid,
    Uuid,
    Uuid,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

fn to_record(row: SessionRow) -> SessionRecord {
    let (id, uid, fam, created, expires, revoked, ip, ua) = row;
    SessionRecord {
        id: id.to_string(),
        user_id: uid.to_string(),
        family_id: fam.to_string(),
        created_at: created,
        expires_at: expires,
        revoked_at: revoked,
        ip,
        user_agent: ua,
    }
}

impl PgSessionStore {
    /// Create from an existing pool.
    #[must_use]
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }

    fn internal(e: impl std::fmt::Display) -> StorageError {
        StorageError::Internal(e.to_string())
    }
}

impl SessionStore for PgSessionStore {
    async fn create_session(
        &self,
        user_id: &str,
        user_agent: Option<&str>,
        ip: Option<&str>,
        ttl_secs: i64,
    ) -> Result<SessionRecord, StorageError> {
        let uid = Uuid::parse_str(user_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        let sid = Uuid::new_v4();
        let fam = Uuid::new_v4();
        let now = Utc::now();
        let expires = now + chrono::Duration::seconds(ttl_secs);

        sqlx::query(
            "INSERT INTO auth_sessions (id, user_id, family_id, user_agent, ip_address, created_at, expires_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(sid)
        .bind(uid)
        .bind(fam)
        .bind(user_agent)
        .bind(ip)
        .bind(now)
        .bind(expires)
        .execute(&self.pool)
        .await
        .map_err(Self::internal)?;

        Ok(SessionRecord {
            id: sid.to_string(),
            user_id: user_id.to_string(),
            family_id: fam.to_string(),
            created_at: now,
            expires_at: expires,
            revoked_at: None,
            ip: ip.map(str::to_string),
            user_agent: user_agent.map(str::to_string),
        })
    }

    async fn rotate_refresh(
        &self,
        family_id: &str,
        presented_jti: &str,
    ) -> Result<RefreshOutcome, StorageError> {
        let fam = Uuid::parse_str(family_id).map_err(|e| StorageError::NotFound(e.to_string()))?;

        // Reuse detection: if the jti was already consumed, revoke the family
        let already: Option<(i64,)> = sqlx::query_as(
            "SELECT COUNT(*) FROM auth_refresh_uses WHERE family_id = $1 AND jti = $2",
        )
        .bind(fam)
        .bind(presented_jti)
        .fetch_optional(&self.pool)
        .await
        .map_err(Self::internal)?;

        if let Some((count,)) = already
            && count > 0
        {
            // Reuse detected: revoke entire family
            sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE family_id = $1")
                .bind(fam)
                .execute(&self.pool)
                .await
                .map_err(Self::internal)?;
            return Ok(RefreshOutcome::ReuseDetected);
        }

        // Record this jti as consumed
        sqlx::query(
            "INSERT INTO auth_refresh_uses (family_id, jti, consumed_at) VALUES ($1, $2, now())",
        )
        .bind(fam)
        .bind(presented_jti)
        .execute(&self.pool)
        .await
        .map_err(Self::internal)?;

        Ok(RefreshOutcome::Invalid)
    }

    async fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, StorageError> {
        let sid = Uuid::parse_str(session_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        let row: Option<SessionRow> =
            sqlx::query_as(
                "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, ip_address, user_agent \
                 FROM auth_sessions WHERE id = $1 AND revoked_at IS NULL AND expires_at > now()",
            )
            .bind(sid)
            .fetch_optional(&self.pool)
            .await
            .map_err(Self::internal)?;

        Ok(row.map(to_record))
    }

    async fn list_sessions(&self, user_id: &str) -> Result<Vec<SessionRecord>, StorageError> {
        let uid = Uuid::parse_str(user_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        let rows: Vec<SessionRow> =
            sqlx::query_as(
                "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, ip_address, user_agent \
                 FROM auth_sessions WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now() \
                 ORDER BY created_at DESC",
            )
            .bind(uid)
            .fetch_all(&self.pool)
            .await
            .map_err(Self::internal)?;

        Ok(rows.into_iter().map(to_record).collect())
    }

    async fn revoke_session(&self, session_id: &str) -> Result<(), StorageError> {
        let sid = Uuid::parse_str(session_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE id = $1")
            .bind(sid)
            .execute(&self.pool)
            .await
            .map_err(Self::internal)?;
        Ok(())
    }

    async fn revoke_all_for_user(&self, user_id: &str) -> Result<u64, StorageError> {
        let uid = Uuid::parse_str(user_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        let result = sqlx::query("UPDATE auth_sessions SET revoked_at = now() WHERE user_id = $1")
            .bind(uid)
            .execute(&self.pool)
            .await
            .map_err(Self::internal)?;
        Ok(result.rows_affected())
    }

    async fn record_refresh_use(&self, family_id: &str, jti: &str) -> Result<(), StorageError> {
        let fam = Uuid::parse_str(family_id).map_err(|e| StorageError::NotFound(e.to_string()))?;
        sqlx::query(
            "INSERT INTO auth_refresh_uses (family_id, jti, consumed_at) VALUES ($1, $2, now())",
        )
        .bind(fam)
        .bind(jti)
        .execute(&self.pool)
        .await
        .map_err(Self::internal)?;
        Ok(())
    }
}

/// Postgres-backed identity provider using the `users` table.
#[derive(Clone)]
pub struct PgIdentityProvider {
    pool: sqlx::PgPool,
}

impl PgIdentityProvider {
    /// Create from an existing pool.
    #[must_use]
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

impl IdentityProvider for PgIdentityProvider {
    async fn verify_credentials(
        &self,
        email: &str,
        password: &str,
    ) -> Result<Option<UserIdentity>, StorageError> {
        let row: Option<(Uuid, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT id, email, password_hash, role::text, first_name FROM users WHERE email = $1 AND is_active = true",
        )
        .bind(email.to_lowercase())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| StorageError::Internal(e.to_string()))?;

        let Some((id, email, hash, role, name)) = row else {
            return Ok(None);
        };

        if !crate::password::verify_password(password, &hash)
            .map_err(|e| StorageError::Internal(e.to_string()))?
        {
            return Ok(None);
        }

        let _ = name; // available for future display_name extension
        Ok(Some(UserIdentity {
            id: id.to_string(),
            email,
            role,
        }))
    }

    fn claims_for(&self, user: &UserIdentity) -> Claims {
        Claims {
            sub: user.id.clone(),
            email: user.email.clone(),
            role: user.role.clone(),
            exp: 0,
            iat: 0,
            typ: None,
            jti: None,
            sid: None,
            fam: None,
        }
    }
}
