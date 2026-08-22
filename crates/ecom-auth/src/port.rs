//! IdentityProvider port — the seam where an external IdP (e.g. Zitadel)
//! could replace the in-house implementation without touching routes.

use ecom_core::CoreError;

use crate::tokens::Claims;

/// A live session as seen by the store.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: String,
    pub user_id: String,
    /// Refresh-token family id.
    pub family_id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub revoked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
}

/// Result of rotating a refresh token.
#[derive(Debug)]
pub enum RefreshOutcome {
    /// Rotation succeeded — new tokens may be minted for this session.
    Rotated { session: SessionRecord },
    /// The presented refresh token belongs to a family that was already
    /// rotated (possible theft). The family is revoked; login is required.
    ReuseDetected,
    /// Session unknown, expired, or revoked.
    Invalid,
}

/// Port for session persistence and revocation.
pub trait SessionStore: Send + Sync {
    /// Create a session with a fresh refresh family.
    fn create_session(
        &self,
        user_id: &str,
        user_agent: Option<&str>,
        ip: Option<&str>,
        ttl_secs: i64,
    ) -> impl std::future::Future<Output = Result<SessionRecord, CoreError>> + Send;

    /// Rotate a refresh family: marks the old token id consumed and issues
    /// the next in the family. Detects reuse of an already-consumed token.
    fn rotate_refresh(
        &self,
        family_id: &str,
        presented_jti: &str,
    ) -> impl std::future::Future<Output = Result<RefreshOutcome, CoreError>> + Send;

    /// Fetch a live (non-revoked, non-expired) session by id.
    fn get_session(
        &self,
        session_id: &str,
    ) -> impl std::future::Future<Output = Result<Option<SessionRecord>, CoreError>> + Send;

    /// List live sessions for a user (device listing UI).
    fn list_sessions(
        &self,
        user_id: &str,
    ) -> impl std::future::Future<Output = Result<Vec<SessionRecord>, CoreError>> + Send;

    /// Revoke one session.
    fn revoke_session(
        &self,
        session_id: &str,
    ) -> impl std::future::Future<Output = Result<(), CoreError>> + Send;

    /// Revoke every session for a user (password change/reset, logout-all).
    fn revoke_all_for_user(
        &self,
        user_id: &str,
    ) -> impl std::future::Future<Output = Result<u64, CoreError>> + Send;

    /// Track a consumed refresh-token id within a family (for reuse
    /// detection when rotation happens out-of-band).
    fn record_refresh_use(
        &self,
        family_id: &str,
        jti: &str,
    ) -> impl std::future::Future<Output = Result<(), CoreError>> + Send;
}

/// Identity data the auth router needs beyond sessions.
#[derive(Debug, Clone)]
pub struct UserIdentity {
    pub id: String,
    pub email: String,
    pub role: String,
}

/// Unified identity operations used by both policy pipelines.
pub trait IdentityProvider: Send + Sync {
    /// Exchange credentials for an identity (verification only; session
    /// issuance is policy-gated above this port).
    fn verify_credentials(
        &self,
        email: &str,
        password: &str,
    ) -> impl std::future::Future<Output = Result<Option<UserIdentity>, CoreError>> + Send;

    /// Claims snapshot for token minting.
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
