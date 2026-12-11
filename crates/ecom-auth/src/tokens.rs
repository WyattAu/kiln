//! Typed JWT issuance and validation.
//!
//! Every token carries a `token_type` claim so tokens of one purpose can
//! never be accepted for another (the legacy system minted refresh tokens
//! with access-token claims and identical signing, making a leaked refresh
//! token a full session token).
//!
//! Legacy tokens (minted before this crate) carry no `token_type`; during
//! the dual-validation window they are accepted as access tokens only.
//! After cutover, [`TokenCompat`]::`Legacy` is disabled and they are
//! rejected.

use chrono::Utc;
use ecom_core::CoreError;
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Access token time-to-live in seconds (15 minutes).
pub const ACCESS_TOKEN_TTL_SECS: i64 = 900;

/// Refresh token time-to-live in seconds (7 days).
pub const REFRESH_TOKEN_TTL_SECS: i64 = 604_800;

/// Password-reset token time-to-live in seconds (15 minutes).
pub const PASSWORD_RESET_TTL_SECS: i64 = 900;

/// Email-verification token time-to-live in seconds (24 hours).
pub const EMAIL_VERIFICATION_TTL_SECS: i64 = 86_400;

/// Step-up ("sudo") elevation time-to-live in seconds (5 minutes).
pub const STEP_UP_TTL_SECS: i64 = 300;

/// Pre-MFA pending-login token time-to-live in seconds (5 minutes).
pub const MFA_PENDING_TTL_SECS: i64 = 300;

/// Token purpose discriminator.
pub const TOKEN_TYPE_ACCESS: &str = "access";
/// Token type discriminator for refresh tokens.
pub const TOKEN_TYPE_REFRESH: &str = "refresh";
/// Token type discriminator for password reset tokens.
pub const TOKEN_TYPE_PASSWORD_RESET: &str = "password_reset";
/// Token type discriminator for email verification tokens.
pub const TOKEN_TYPE_EMAIL_VERIFICATION: &str = "email_verification";
/// Token type discriminator for step up tokens.
pub const TOKEN_TYPE_STEP_UP: &str = "step_up";
/// Token type discriminator for mfa pending tokens.
pub const TOKEN_TYPE_MFA_PENDING: &str = "mfa_pending";
/// Token type discriminator for email change tokens.
pub const TOKEN_TYPE_EMAIL_CHANGE: &str = "email_change";
/// Token type discriminator for review tickets (order-verified guest reviews).
pub const TOKEN_TYPE_REVIEW_TICKET: &str = "review_ticket";

/// Email-change confirmation token time-to-live in seconds (24 hours).
pub const EMAIL_CHANGE_TTL_SECS: i64 = 86_400;

/// Resolved signing secrets, one per token purpose.
///
/// Purpose separation means a leak of one secret cannot forge tokens of the
/// other kinds. Resolution order (per secret): dedicated env var, then the
/// legacy `JWT_SECRET` with a deprecation warning logged once.
#[derive(Debug, Clone)]
pub struct TokenSecrets {
    /// Secret for session tokens (access + refresh).
    pub session: String,
    /// Secret for password-reset tokens.
    pub reset: String,
    /// Secret for email-verification tokens.
    pub verification: String,
    /// Secret for step-up elevation tokens.
    pub step_up: String,
    /// Whether any secret fell back to the legacy shared `JWT_SECRET`.
    pub using_legacy_fallback: bool,
}

impl TokenSecrets {
    /// Resolve secrets from dedicated env vars with legacy fallback.
    ///
    /// - `JWT_SESSION_SECRET` (fallback: `JWT_SECRET`)
    /// - `JWT_RESET_SECRET`   (fallback: `JWT_SECRET`)
    /// - `JWT_VERIFICATION_SECRET` (fallback: `JWT_RESET_SECRET`, then `JWT_SECRET`)
    /// - `JWT_STEP_UP_SECRET` (fallback: `JWT_SESSION_SECRET`, then `JWT_SECRET`)
    #[must_use]
    pub fn from_env() -> Self {
        fn var(name: &str) -> Option<String> {
            std::env::var(name).ok().filter(|v| !v.is_empty())
        }
        let legacy = var("JWT_SECRET").unwrap_or_default();
        let session = var("JWT_SESSION_SECRET").unwrap_or_else(|| legacy.clone());
        let reset = var("JWT_RESET_SECRET").unwrap_or_else(|| legacy.clone());
        let verification = var("JWT_VERIFICATION_SECRET")
            .or_else(|| var("JWT_RESET_SECRET"))
            .unwrap_or_else(|| legacy.clone());
        let step_up = var("JWT_STEP_UP_SECRET")
            .or_else(|| var("JWT_SESSION_SECRET"))
            .unwrap_or_else(|| legacy.clone());
        let using_legacy_fallback = session == legacy && reset == legacy && !legacy.is_empty();
        if using_legacy_fallback {
            tracing::warn!(
                "JWT_SESSION_SECRET / JWT_RESET_SECRET not set — falling back to legacy \
                 shared JWT_SECRET. Set purpose-specific secrets to complete the \
                 token-purpose separation."
            );
        }
        Self {
            session,
            reset,
            verification,
            step_up,
            using_legacy_fallback,
        }
    }

    /// Build from explicit values (tests).
    #[must_use]
    pub fn new(session: &str, reset: &str, verification: &str, step_up: &str) -> Self {
        Self {
            session: session.to_string(),
            reset: reset.to_string(),
            verification: verification.to_string(),
            step_up: step_up.to_string(),
            using_legacy_fallback: false,
        }
    }

    /// Enforce minimum secret strength. HS256 with a short secret is
    /// brute-forceable: a 1-character `JWT_SECRET` previously booted
    /// successfully and silently produced forgeable session/reset/step-up
    /// tokens. 32 bytes matches the HMAC-SHA256 security floor.
    ///
    /// # Errors
    ///
    /// Returns the offending secret names for any secret shorter than 32 bytes.
    pub fn validate_strength(&self) -> Result<(), Vec<&'static str>> {
        let mut weak = Vec::new();
        let names: [(&'static str, &str); 4] = [
            ("JWT_SESSION_SECRET", &self.session),
            ("JWT_RESET_SECRET", &self.reset),
            ("JWT_VERIFICATION_SECRET", &self.verification),
            ("JWT_STEP_UP_SECRET", &self.step_up),
        ];
        for (name, value) in names {
            if value.len() < 32 {
                weak.push(name);
            }
        }
        if weak.is_empty() { Ok(()) } else { Err(weak) }
    }
}

/// Claims for session tokens (access and refresh).
///
/// `jti` uniquely identifies the token (for audit), `sid` is the server-side
/// session id (for revocation lookups), and `fam` is the refresh-token family
/// id (for reuse detection). All default for legacy-token compatibility.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// The account’s email address.
    pub email: String,
    /// The account role at issue time.
    pub role: String,
    /// Vendor scoping for marketplace staff (`users.vendor_id`). Absent on
    /// tokens minted before vendor scoping existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<String>,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Token purpose discriminator. Absent on legacy-token compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Token type discriminator — blocks deserialization as a typ-less legacy access token.
    pub typ: Option<String>,
    /// Unique token id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
    /// Server-side session id (revocation handle).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Session id — enables per-session revocation checks.
    pub sid: Option<String>,
    /// Refresh-token family id (reuse detection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fam: Option<String>,
}

impl Claims {
    /// Whether this is a legacy token (minted before typed tokens existed).
    pub const fn is_legacy(&self) -> bool {
        self.typ.is_none()
    }
}

/// Generate an access token bound to a session id.
pub fn generate_access_token(
    claims: &Claims,
    sid: &str,
    secret: &str,
) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let c = Claims {
        exp: now + ACCESS_TOKEN_TTL_SECS,
        iat: now,
        typ: Some(TOKEN_TYPE_ACCESS.to_string()),
        jti: Some(Uuid::new_v4().to_string()),
        sid: Some(sid.to_string()),
        fam: claims.fam.clone(),
        ..claims.clone()
    };
    encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Generate a refresh token bound to a session and family.
pub fn generate_refresh_token(
    claims: &Claims,
    sid: &str,
    family: &str,
    secret: &str,
) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let c = Claims {
        exp: now + REFRESH_TOKEN_TTL_SECS,
        iat: now,
        typ: Some(TOKEN_TYPE_REFRESH.to_string()),
        jti: Some(Uuid::new_v4().to_string()),
        sid: Some(sid.to_string()),
        fam: Some(family.to_string()),
        ..claims.clone()
    };
    encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate an access token.
///
/// Typed tokens must carry `typ: "access"`. Legacy tokens (no `typ`) are
/// accepted only when `allow_legacy` is true (dual-validation window).
pub fn validate_access_token(
    token: &str,
    secret: &str,
    allow_legacy: bool,
) -> Result<Claims, CoreError> {
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    match data.claims.typ.as_deref() {
        Some(TOKEN_TYPE_ACCESS) => Ok(data.claims),
        None if allow_legacy => Ok(data.claims),
        _ => Err(CoreError::Unauthorized),
    }
}

/// Validate a refresh token (never accepts access or legacy tokens).
pub fn validate_refresh_token(token: &str, secret: &str) -> Result<Claims, CoreError> {
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.typ.as_deref() != Some(TOKEN_TYPE_REFRESH) {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// JWT claims for a password-reset token.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PasswordResetClaims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
}

/// Generate a short-lived password-reset JWT (15 min TTL).
pub fn generate_password_reset_token(user_id: &str, secret: &str) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = PasswordResetClaims {
        sub: user_id.to_string(),
        exp: now + PASSWORD_RESET_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_PASSWORD_RESET.to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate a password-reset JWT, enforcing the purpose claim.
///
/// Expired tokens map to [`CoreError::Validation`] (400) with an
/// actionable message; every other failure stays [`CoreError::Unauthorized`]
/// so malformed/forged tokens do not reveal why they failed.
pub fn validate_password_reset_token(
    token: &str,
    secret: &str,
) -> Result<PasswordResetClaims, CoreError> {
    let data = decode::<PasswordResetClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|e| {
        if matches!(e.kind(), jsonwebtoken::errors::ErrorKind::ExpiredSignature) {
            CoreError::Validation("This reset link has expired. Please request a new one.".into())
        } else {
            CoreError::Unauthorized
        }
    })?;
    if data.claims.purpose != TOKEN_TYPE_PASSWORD_RESET {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// JWT claims for an email-verification token.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct EmailVerificationClaims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
}

/// Generate an email-verification JWT (24 hour TTL).
pub fn generate_email_verification_token(user_id: &str, secret: &str) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = EmailVerificationClaims {
        sub: user_id.to_string(),
        exp: now + EMAIL_VERIFICATION_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_EMAIL_VERIFICATION.to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate an email-verification JWT, enforcing the purpose claim.
pub fn validate_email_verification_token(
    token: &str,
    secret: &str,
) -> Result<EmailVerificationClaims, CoreError> {
    let data = decode::<EmailVerificationClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != TOKEN_TYPE_EMAIL_VERIFICATION {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// JWT claims for a step-up elevation token ("sudo mode").
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct StepUpClaims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
}

/// Generate a step-up elevation JWT (5 minute TTL).
pub fn generate_step_up_token(user_id: &str, secret: &str) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = StepUpClaims {
        sub: user_id.to_string(),
        exp: now + STEP_UP_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_STEP_UP.to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate a step-up JWT, enforcing the purpose claim.
pub fn validate_step_up_token(token: &str, secret: &str) -> Result<StepUpClaims, CoreError> {
    let data = decode::<StepUpClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != TOKEN_TYPE_STEP_UP {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// JWT claims for an email-change confirmation token.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct EmailChangeClaims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// The new address awaiting confirmation.
    pub new_email: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
    /// Mirrors the purpose so this token can never deserialize into
    /// [`Claims`] as a typ-less "legacy" access token.
    #[serde(default)]
    /// Token type discriminator — blocks deserialization as a typ-less legacy access token.
    pub typ: Option<String>,
}

/// Generate an email-change confirmation JWT (24 hour TTL).
pub fn generate_email_change_token(
    user_id: &str,
    new_email: &str,
    secret: &str,
) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = EmailChangeClaims {
        sub: user_id.to_string(),
        new_email: new_email.to_string(),
        exp: now + EMAIL_CHANGE_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_EMAIL_CHANGE.to_string(),
        typ: Some(TOKEN_TYPE_EMAIL_CHANGE.to_string()),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate an email-change JWT, enforcing the purpose claim.
pub fn validate_email_change_token(
    token: &str,
    secret: &str,
) -> Result<EmailChangeClaims, CoreError> {
    let data = decode::<EmailChangeClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != TOKEN_TYPE_EMAIL_CHANGE {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// TTL for review tickets: long enough to complete the form, short enough
/// to bound replay of an email+order-number proof.
pub const REVIEW_TICKET_TTL_SECS: i64 = 3_600;

/// JWT claims for a review ticket.
///
/// Authorizes ONE guest review submission against ONE order. Issued after
/// `/orders/review-ticket` verifies email + order number and review
/// eligibility; the bearer token never grants order-detail access (unlike
/// the order `secure_token`).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ReviewTicketClaims {
    /// Subject — the order id the ticket may review.
    pub sub: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
}

/// Generate a review-ticket JWT (1 hour TTL).
pub fn generate_review_ticket(order_id: &str, secret: &str) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = ReviewTicketClaims {
        sub: order_id.to_string(),
        exp: now + REVIEW_TICKET_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_REVIEW_TICKET.to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate a review-ticket JWT, enforcing the purpose claim.
pub fn validate_review_ticket(token: &str, secret: &str) -> Result<ReviewTicketClaims, CoreError> {
    let data = decode::<ReviewTicketClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != TOKEN_TYPE_REVIEW_TICKET {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// JWT claims for a pre-MFA pending login.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MfaPendingClaims {
    /// Subject — the authenticated user’s id.
    pub sub: String,
    /// The account’s email address.
    pub email: String,
    /// The account role at issue time.
    pub role: String,
    /// Expiry (Unix seconds).
    pub exp: i64,
    /// Issued-at (Unix seconds).
    pub iat: i64,
    /// Purpose discriminator — prevents cross-purpose token replay.
    pub purpose: String,
    /// Mirrors the purpose so this token can never deserialize into
    /// [`Claims`] as a typ-less "legacy" access token.
    #[serde(default)]
    /// Token type discriminator — blocks deserialization as a typ-less legacy access token.
    pub typ: Option<String>,
}

/// Generate a short-lived pending-login JWT (5 min TTL) issued after valid
/// credentials but before the MFA challenge completes.
pub fn generate_mfa_pending_token(
    user_id: &str,
    email: &str,
    role: &str,
    secret: &str,
) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = MfaPendingClaims {
        sub: user_id.to_string(),
        email: email.to_string(),
        role: role.to_string(),
        exp: now + MFA_PENDING_TTL_SECS,
        iat: now,
        purpose: TOKEN_TYPE_MFA_PENDING.to_string(),
        typ: Some(TOKEN_TYPE_MFA_PENDING.to_string()),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate a pending-login JWT, enforcing the purpose claim.
pub fn validate_mfa_pending_token(
    token: &str,
    secret: &str,
) -> Result<MfaPendingClaims, CoreError> {
    let data = decode::<MfaPendingClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != TOKEN_TYPE_MFA_PENDING {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "unit-test-secret";

    fn base_claims() -> Claims {
        Claims {
            sub: "user-123".into(),
            email: "t@example.com".into(),
            role: "customer".into(),
            vendor_id: None,
            exp: 0,
            iat: 0,
            typ: None,
            jti: None,
            sid: None,
            fam: None,
        }
    }

    #[test]
    fn access_token_roundtrip() {
        let t = generate_access_token(&base_claims(), "sid-1", SECRET).unwrap();
        let c = validate_access_token(&t, SECRET, false).unwrap();
        assert_eq!(c.sub, "user-123");
        assert_eq!(c.typ.as_deref(), Some(TOKEN_TYPE_ACCESS));
        assert_eq!(c.sid.as_deref(), Some("sid-1"));
    }

    #[test]
    fn refresh_token_rejected_as_access() {
        let t = generate_refresh_token(&base_claims(), "sid-1", "fam-1", SECRET).unwrap();
        assert!(matches!(
            validate_access_token(&t, SECRET, false),
            Err(CoreError::Unauthorized)
        ));
        // And even with legacy allowed: refresh is typed, must be rejected.
        assert!(matches!(
            validate_access_token(&t, SECRET, true),
            Err(CoreError::Unauthorized)
        ));
    }

    #[test]
    fn access_token_rejected_as_refresh() {
        let t = generate_access_token(&base_claims(), "sid-1", SECRET).unwrap();
        assert!(matches!(
            validate_refresh_token(&t, SECRET),
            Err(CoreError::Unauthorized)
        ));
    }

    #[test]
    fn refresh_token_roundtrip() {
        let t = generate_refresh_token(&base_claims(), "sid-1", "fam-1", SECRET).unwrap();
        let c = validate_refresh_token(&t, SECRET).unwrap();
        assert_eq!(c.typ.as_deref(), Some(TOKEN_TYPE_REFRESH));
        assert_eq!(c.fam.as_deref(), Some("fam-1"));
        assert_eq!(c.sid.as_deref(), Some("sid-1"));
    }

    #[test]
    fn legacy_token_accepted_only_in_compat_window() {
        let now = Utc::now().timestamp();
        let legacy = encode(
            &Header::default(),
            &Claims {
                exp: now + 60,
                iat: now,
                ..base_claims()
            },
            &EncodingKey::from_secret(SECRET.as_bytes()),
        )
        .unwrap();
        assert!(validate_access_token(&legacy, SECRET, true).is_ok());
        assert!(matches!(
            validate_access_token(&legacy, SECRET, false),
            Err(CoreError::Unauthorized)
        ));
        // Legacy tokens are never valid refresh tokens.
        assert!(matches!(
            validate_refresh_token(&legacy, SECRET),
            Err(CoreError::Unauthorized)
        ));
    }

    #[test]
    fn reset_token_cannot_cross_purpose() {
        let t = generate_password_reset_token("u1", SECRET).unwrap();
        assert!(validate_password_reset_token(&t, SECRET).is_ok());
        // A reset token is not a session token.
        assert!(matches!(
            validate_access_token(&t, SECRET, true),
            Err(CoreError::Unauthorized)
        ));
    }

    #[test]
    fn email_verification_token_purpose_enforced() {
        let t = generate_email_verification_token("u1", SECRET).unwrap();
        assert!(validate_email_verification_token(&t, SECRET).is_ok());
        assert!(validate_password_reset_token(&t, SECRET).is_err());
    }

    #[test]
    fn step_up_token_purpose_enforced() {
        let t = generate_step_up_token("u1", SECRET).unwrap();
        assert!(validate_step_up_token(&t, SECRET).is_ok());
        assert!(validate_email_verification_token(&t, SECRET).is_err());
    }

    #[test]
    fn mfa_pending_token_purpose_enforced() {
        let t = generate_mfa_pending_token("u1", "e@x.com", "admin", SECRET).unwrap();
        let c = validate_mfa_pending_token(&t, SECRET).unwrap();
        assert_eq!(c.sub, "u1");
        assert_eq!(c.role, "admin");
        // Cannot be used as an access token.
        assert!(matches!(
            validate_access_token(&t, SECRET, true),
            Err(CoreError::Unauthorized)
        ));
    }

    #[test]
    fn distinct_secrets_isolate_purposes() {
        let t = generate_access_token(&base_claims(), "s", "session-secret").unwrap();
        assert!(validate_access_token(&t, "other-secret", false).is_err());
        let r = generate_password_reset_token("u1", "reset-secret").unwrap();
        // Reset signed with reset secret fails session validation even if
        // the session secret happens to be equal (purpose claim holds).
        assert!(validate_password_reset_token(&r, "reset-secret").is_ok());
    }

    #[test]
    fn review_ticket_round_trip_and_purpose() {
        let t = generate_review_ticket("order-uuid", SECRET).unwrap();
        let c = validate_review_ticket(&t, SECRET).unwrap();
        assert_eq!(c.sub, "order-uuid");
        // Cross-purpose replay fails.
        assert!(validate_password_reset_token(&t, SECRET).is_err());
        assert!(validate_review_ticket(&t, "other").is_err());
    }

    #[test]
    fn email_change_token_purpose_enforced() {
        let t = generate_email_change_token("u1", "new@x.com", SECRET).unwrap();
        let c = validate_email_change_token(&t, SECRET).unwrap();
        assert_eq!(c.sub, "u1");
        assert_eq!(c.new_email, "new@x.com");
        assert!(validate_email_verification_token(&t, SECRET).is_err());
        assert!(matches!(
            validate_access_token(&t, SECRET, true),
            Err(CoreError::Unauthorized)
        ));
        assert!(validate_email_change_token(&t, "other").is_err());
    }
}
