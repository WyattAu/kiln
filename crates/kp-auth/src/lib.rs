//! # kp-auth
//!
//! Production-grade authentication and identity library extracted from
//! Kingston Peptides' e-commerce engine. Typed JWTs with cross-purpose
//! rejection, Argon2id password hashing, TOTP MFA with encrypted secrets,
//! WebAuthn passkeys, scoped API keys, and a declarative policy engine.
//!
//! ## Quick start
//!
//! ```ignore
//! use kp_auth::{TokenSecrets, Claims, TokenPurpose};
//!
//! // Build secrets (env vars, config file, or Vault — your choice)
//! let secrets = TokenSecrets::builder()
//!     .session("your-32-byte-session-secret")
//!     .reset("your-32-byte-reset-secret")
//!     .verification("your-32-byte-verification-secret")
//!     .step_up("your-32-byte-step-up-secret")
//!     .build()
//!     .unwrap();
//!
//! // Generate an access token
//! let claims = SessionClaims::new(
//!     "user-uuid",
//!     "user@example.com",
//!     "admin",
//!     Some("session-uuid"),
//!     Some("family-uuid"),
//! );
//! let token = kp_auth::generate_access_token(&claims, &secrets.session).unwrap();
//!
//! // Validate (rejects refresh tokens used as access tokens)
//! let decoded: SessionClaims = kp_auth::validate_access_token(&token, &secrets.session).unwrap();
//! assert_eq!(decoded.sub, "user-uuid");
//! ```
//!
//! ## Feature flags
//!
//! - `totp` (default): TOTP generation/verification + AES-GCM encrypted secrets
//! - `webauthn`: WebAuthn/passkey ceremonies
//! - `api-keys` (default): Scoped API key generation + SHA-256 hashing
//! - `policy` (default): Staff vs customer auth policy engine
//! - `postgres`: Postgres adapter implementing the port traits

pub mod password;
pub mod port;
pub mod tokens;

#[cfg(feature = "totp")]
pub mod secrets;
#[cfg(feature = "totp")]
pub mod totp;

#[cfg(feature = "webauthn")]
pub mod webauthn;

#[cfg(feature = "api-keys")]
pub mod api_keys;

#[cfg(feature = "policy")]
pub mod policy;

#[cfg(feature = "postgres")]
pub mod adapters;

// ── Re-exports: the public API surface ─────────────────────────────

pub use password::{PasswordError, hash_password, verify_password};
pub use port::{IdentityProvider, SessionStore};
pub use tokens::{
    Claims, Claims as SessionClaims, EmailChangeClaims, EmailVerificationClaims, MfaPendingClaims,
    PasswordResetClaims, StepUpClaims, TokenSecrets, generate_access_token,
    generate_email_change_token, generate_email_verification_token, generate_mfa_pending_token,
    generate_password_reset_token, generate_refresh_token, generate_step_up_token,
    validate_access_token, validate_email_change_token, validate_email_verification_token,
    validate_mfa_pending_token, validate_password_reset_token, validate_refresh_token,
    validate_step_up_token,
};

#[cfg(feature = "totp")]
pub use secrets::{SecretError, open, seal};
#[cfg(feature = "totp")]
pub use totp::{
    generate_recovery_codes, generate_totp_enrollment, hash_recovery_code, verify_totp,
};

#[cfg(feature = "webauthn")]
pub use webauthn::{
    WebauthnError, build_webauthn, finish_authentication, finish_registration,
    start_authentication, start_registration,
};

#[cfg(feature = "api-keys")]
pub use api_keys::{ApiKeyError, Scope, generate_api_key, hash_api_key};

#[cfg(feature = "policy")]
pub use policy::{
    AuthPolicy, MfaGate, OP_API_KEY_CREATE, OP_FEATURE_TOGGLE, OP_GDPR_ERASURE, OP_ISSUE_REFUND,
    OP_WORKER_TRIGGER, PolicyKind, UserRole, evaluate_mfa_gate, policy_for, requires_step_up,
};

// ── Unified error type ─────────────────────────────────────────────

/// Unified error for all kp-auth operations.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// Token generation/validation failure.
    #[error("token error: {0}")]
    Token(#[from] tokens::TokenError),

    /// Password hashing/verification failure.
    #[error("password error: {0}")]
    Password(#[from] password::PasswordError),

    /// TOTP verification failure.
    #[cfg(feature = "totp")]
    #[error("totp error: {0}")]
    Totp(#[from] totp::TotpError),

    /// Secret encryption/decryption failure.
    #[cfg(feature = "totp")]
    #[error("secret error: {0}")]
    Secret(#[from] secrets::SecretError),

    /// WebAuthn ceremony failure.
    #[cfg(feature = "webauthn")]
    #[error("webauthn error: {0}")]
    Webauthn(#[from] webauthn::WebauthnError),

    /// API key generation/hashing failure.
    #[cfg(feature = "api-keys")]
    #[error("api key error: {0}")]
    ApiKey(#[from] api_keys::ApiKeyError),

    /// Underlying storage failure (from the port traits).
    #[error("storage error: {0}")]
    Storage(String),

    /// Policy denied the operation.
    #[error("policy denied: {0}")]
    PolicyDenied(String),
}

/// Result alias for all kp-auth operations.
pub type AuthResult<T> = Result<T, AuthError>;

// ── Crate metadata ─────────────────────────────────────────────────

/// Semantic version of this library.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_set() {
        assert!(!VERSION.is_empty());
    }
}
