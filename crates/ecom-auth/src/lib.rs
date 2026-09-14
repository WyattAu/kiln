//! ecom-auth — unified identity crate.
//!
//! One front door, two policy pipelines (staff vs. customer) over shared
//! machinery: typed tokens, sessions with refresh families, TOTP/passkey
//! MFA, API keys, and password handling.
//!
//! The crate is deliberately free of HTTP and SQL concerns; ecom-db
//! implements the [`port::SessionStore`] trait and ecom-http mounts the
//! routes that call into this crate.

pub mod api_keys;
pub mod password;
pub mod policy;
pub mod port;
pub mod secrets;
pub mod tokens;
pub mod totp;
pub mod webauthn;

pub use api_keys::{
    API_KEY_PREFIX, GeneratedKey, Scope, generate_api_key, hash_api_key, parse_api_key_header,
    prefix_of, scopes_satisfied,
};
pub use password::{hash_password, validate_password_policy, verify_password};
pub use policy::{
    AuthPolicy, CUSTOMER_POLICY, LOCKOUT_SECS, MAX_FAILED_ATTEMPTS, MfaGate, OP_API_KEY_CREATE,
    OP_FEATURE_TOGGLE, OP_GDPR_ERASURE, OP_ISSUE_REFUND, OP_WORKER_TRIGGER, PolicyKind,
    STAFF_POLICY, evaluate_mfa_gate, policy_for, requires_step_up,
};
pub use port::{IdentityProvider, RefreshOutcome, SessionRecord, SessionStore, UserIdentity};
pub use tokens::{
    ACCESS_TOKEN_TTL_SECS, Claims, EMAIL_CHANGE_TTL_SECS, EMAIL_VERIFICATION_TTL_SECS,
    EmailChangeClaims, EmailVerificationClaims, MFA_PENDING_TTL_SECS, MfaPendingClaims,
    PASSWORD_RESET_TTL_SECS, PasswordResetClaims, REFRESH_TOKEN_TTL_SECS, REVIEW_TICKET_TTL_SECS,
    ReviewTicketClaims, STEP_UP_TTL_SECS, StepUpClaims, TOKEN_TYPE_ACCESS,
    TOKEN_TYPE_EMAIL_CHANGE, TOKEN_TYPE_EMAIL_VERIFICATION, TOKEN_TYPE_MFA_PENDING,
    TOKEN_TYPE_PASSWORD_RESET, TOKEN_TYPE_REFRESH, TOKEN_TYPE_REVIEW_TICKET, TOKEN_TYPE_STEP_UP,
    TokenSecrets, generate_access_token, generate_email_change_token,
    generate_email_verification_token, generate_mfa_pending_token, generate_password_reset_token,
    generate_refresh_token, generate_review_ticket, generate_step_up_token,
    validate_access_token, validate_email_change_token, validate_email_verification_token,
    validate_mfa_pending_token, validate_password_reset_token, validate_refresh_token,
    validate_review_ticket, validate_step_up_token,
};
pub use totp::{
    TotpEnrollment, generate_recovery_codes, generate_totp_enrollment, hash_pickup_code,
    hash_recovery_code, verify_totp,
};

pub use webauthn::{
    CHALLENGE_TTL_SECS, WebauthnChallenge, base64_decode, base64_encode, build_webauthn,
    decode_passkey, encode_passkey, finish_authentication, finish_registration,
    start_authentication, start_registration,
};

pub use secrets::{open, seal};
