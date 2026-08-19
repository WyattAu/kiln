use axum::extract::FromRef;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use ecom_core::CoreError;
use ecom_core::enums::UserRole;
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};

use crate::config::Config;

/// Access token time-to-live in seconds (15 minutes).
const ACCESS_TOKEN_TTL_SECS: i64 = 900;

/// Refresh token time-to-live in seconds (7 days).
const REFRESH_TOKEN_TTL_SECS: i64 = 604_800;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    pub sub: String,
    pub email: String,
    pub role: String,
    pub exp: i64,
    pub iat: i64,
}

pub fn generate_access_token(claims: &Claims, secret: &str) -> Result<String, CoreError> {
    let mut c = claims.clone();
    c.exp = chrono::Utc::now().timestamp() + ACCESS_TOKEN_TTL_SECS;
    c.iat = chrono::Utc::now().timestamp();
    encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

pub fn generate_refresh_token(claims: &Claims, secret: &str) -> Result<String, CoreError> {
    let mut c = claims.clone();
    c.exp = chrono::Utc::now().timestamp() + REFRESH_TOKEN_TTL_SECS;
    c.iat = chrono::Utc::now().timestamp();
    encode(
        &Header::default(),
        &c,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

pub fn validate_token(token: &str, secret: &str) -> Result<Claims, CoreError> {
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    Ok(data.claims)
}

/// Password reset token time-to-live in seconds (15 minutes).
const PASSWORD_RESET_TTL_SECS: i64 = 900;

/// JWT claims for a password-reset token.
///
/// Distinguished from session tokens by the `purpose` field so a reset token
/// cannot be reused as an auth token (and vice versa).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PasswordResetClaims {
    /// Subject (user ID).
    pub sub: String,
    /// Expiry (unix seconds).
    pub exp: i64,
    /// Issued-at (unix seconds).
    pub iat: i64,
    /// Fixed to `"password_reset"` to prevent cross-purpose token reuse.
    pub purpose: String,
}

/// Generate a short-lived JWT for password reset (15 min TTL).
pub fn generate_password_reset_token(user_id: &str, secret: &str) -> Result<String, CoreError> {
    let now = chrono::Utc::now().timestamp();
    let claims = PasswordResetClaims {
        sub: user_id.to_string(),
        exp: now + PASSWORD_RESET_TTL_SECS,
        iat: now,
        purpose: "password_reset".to_string(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| CoreError::Internal(e.into()))
}

/// Validate a password-reset JWT, enforcing the `purpose` claim.
pub fn validate_password_reset_token(
    token: &str,
    secret: &str,
) -> Result<PasswordResetClaims, CoreError> {
    let data = decode::<PasswordResetClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::default(),
    )
    .map_err(|_| CoreError::Unauthorized)?;
    if data.claims.purpose != "password_reset" {
        return Err(CoreError::Unauthorized);
    }
    Ok(data.claims)
}

/// Extract a cookie value from the raw `Cookie` header string.
pub(crate) fn extract_cookie<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|c| {
        let c = c.trim();
        c.strip_prefix(&format!("{name}="))
    })
}

/// Optional auth — extracts user if authenticated, returns None otherwise.
/// Use when a handler can accept both authenticated and unauthenticated requests.
#[derive(Debug, Clone)]
pub struct MaybeUser(pub Option<AuthUser>);

impl<S> FromRequestParts<S> for MaybeUser
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match AuthUser::from_request_parts(parts, state).await {
            Ok(user) => Ok(Self(Some(user))),
            Err(CoreError::Unauthorized) => Ok(Self(None)),
            Err(e) => Err(e),
        }
    }
}

/// Constant-time string comparison to prevent timing attacks.
fn timing_safe_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        // Still do comparison to avoid length-based timing leak
        let _ = constant_time_eq::constant_time_eq(a.as_bytes(), b.as_bytes());
        return false;
    }
    constant_time_eq::constant_time_eq(a.as_bytes(), b.as_bytes())
}

fn parse_role(s: &str) -> Result<UserRole, CoreError> {
    match s {
        "admin" => Ok(UserRole::Admin),
        "manager" => Ok(UserRole::Manager),
        "viewer" => Ok(UserRole::Viewer),
        "customer" => Ok(UserRole::Customer),
        _ => Err(CoreError::BadRequest(format!("Unknown role: {s}"))),
    }
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: String,
    pub email: String,
    pub role: UserRole,
}

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        // Extract config first (borrows state, not parts).
        let State(config) = State::<Config>::from_request_parts(parts, state)
            .await
            .map_err(|_| CoreError::Internal(anyhow::anyhow!("Config not available")))?;

        // --- Dual-mode auth: try Bearer header first, then cookie ---
        let bearer_token = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_owned);

        let (access_token, used_bearer) = if let Some(tok) = bearer_token {
            (tok, true)
        } else {
            // Fall back to cookie-based auth.
            let cookie_header = parts
                .headers
                .get(axum::http::header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .ok_or(CoreError::Unauthorized)?;
            let cookie_tok =
                extract_cookie(cookie_header, "access_token").ok_or(CoreError::Unauthorized)?;
            (cookie_tok.to_string(), false)
        };

        let claims = validate_token(&access_token, &config.jwt_secret)?;
        let role = parse_role(&claims.role)?;

        // --- CSRF check (cookie auth only) ---
        // Bearer token auth is inherently immune to CSRF because the browser
        // does not automatically attach Authorization headers (unlike cookies).
        // Only enforce double-submit CSRF for cookie-based sessions.
        if !used_bearer {
            let method = &parts.method;
            if method == axum::http::Method::POST
                || method == axum::http::Method::PUT
                || method == axum::http::Method::PATCH
                || method == axum::http::Method::DELETE
            {
                let cookie_header = parts
                    .headers
                    .get(axum::http::header::COOKIE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let csrf_cookie = extract_cookie(cookie_header, "csrf_token");
                let csrf_header = parts
                    .headers
                    .get("X-CSRF-Token")
                    .and_then(|v| v.to_str().ok());

                match (csrf_cookie, csrf_header) {
                    (Some(cookie), Some(header)) if timing_safe_eq(cookie, header) => {}
                    _ => return Err(CoreError::Forbidden("CSRF token mismatch".into())),
                }
            }
        }

        Ok(Self {
            user_id: claims.sub,
            email: claims.email,
            role,
        })
    }
}

#[derive(Debug, Clone)]
pub struct RequireAdminOrManager(pub AuthUser);

impl<S> FromRequestParts<S> for RequireAdminOrManager
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        if !auth.role.is_admin_or_manager() {
            return Err(CoreError::Forbidden("Insufficient permissions".into()));
        }
        Ok(Self(auth))
    }
}

#[derive(Debug, Clone)]
pub struct RequireAdmin(pub AuthUser);

impl<S> FromRequestParts<S> for RequireAdmin
where
    S: Send + Sync,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        if auth.role != UserRole::Admin {
            return Err(CoreError::Forbidden("Admin access required".into()));
        }
        Ok(Self(auth))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json;

    const TEST_SECRET: &str = "test-secret-key-for-unit-tests";

    fn test_claims() -> Claims {
        Claims {
            sub: "user-123".to_string(),
            email: "test@example.com".to_string(),
            role: "admin".to_string(),
            exp: Utc::now().timestamp(),
            iat: Utc::now().timestamp(),
        }
    }

    // --- Token generation ---

    #[test]
    fn generate_access_token_returns_non_empty_string() {
        let token = generate_access_token(&test_claims(), TEST_SECRET).unwrap();
        assert!(!token.is_empty());
    }

    #[test]
    fn generate_refresh_token_returns_non_empty_string() {
        let token = generate_refresh_token(&test_claims(), TEST_SECRET).unwrap();
        assert!(!token.is_empty());
    }

    // --- Access token roundtrip ---

    #[test]
    fn access_token_roundtrip_preserves_claims() {
        let claims = test_claims();
        let token = generate_access_token(&claims, TEST_SECRET).unwrap();
        let decoded = validate_token(&token, TEST_SECRET).unwrap();

        assert_eq!(decoded.sub, "user-123");
        assert_eq!(decoded.email, "test@example.com");
        assert_eq!(decoded.role, "admin");
    }

    #[test]
    fn access_token_has_correct_ttl() {
        let claims = test_claims();
        let before = Utc::now().timestamp();
        let token = generate_access_token(&claims, TEST_SECRET).unwrap();
        let after = Utc::now().timestamp();

        let decoded = validate_token(&token, TEST_SECRET).unwrap();
        let ttl = decoded.exp - decoded.iat;

        assert_eq!(ttl, ACCESS_TOKEN_TTL_SECS);
        assert!(decoded.iat >= before - 1 && decoded.iat <= after + 1);
    }

    // --- Refresh token roundtrip ---

    #[test]
    fn refresh_token_roundtrip_preserves_claims() {
        let claims = test_claims();
        let token = generate_refresh_token(&claims, TEST_SECRET).unwrap();
        let decoded = validate_token(&token, TEST_SECRET).unwrap();

        assert_eq!(decoded.sub, "user-123");
        assert_eq!(decoded.email, "test@example.com");
        assert_eq!(decoded.role, "admin");
    }

    #[test]
    fn refresh_token_has_correct_ttl() {
        let claims = test_claims();
        let token = generate_refresh_token(&claims, TEST_SECRET).unwrap();
        let decoded = validate_token(&token, TEST_SECRET).unwrap();
        let ttl = decoded.exp - decoded.iat;

        assert_eq!(ttl, REFRESH_TOKEN_TTL_SECS);
    }

    // --- validate_token error cases ---

    #[test]
    fn validate_token_wrong_secret_returns_unauthorized() {
        let claims = test_claims();
        let token = generate_access_token(&claims, TEST_SECRET).unwrap();

        let result = validate_token(&token, "wrong-secret");
        assert!(matches!(result, Err(CoreError::Unauthorized)));
    }

    #[test]
    fn validate_token_malformed_token_returns_error() {
        let result = validate_token("not.a.valid.jwt", TEST_SECRET);
        assert!(matches!(result, Err(CoreError::Unauthorized)));
    }

    #[test]
    fn validate_token_empty_string_returns_error() {
        let result = validate_token("", TEST_SECRET);
        assert!(matches!(result, Err(CoreError::Unauthorized)));
    }

    // --- extract_cookie ---

    #[test]
    fn extract_cookie_single_cookie() {
        let header = "session_id=abc123";
        assert_eq!(extract_cookie(header, "session_id"), Some("abc123"));
    }

    #[test]
    fn extract_cookie_multiple_cookies() {
        let header = "session_id=abc123; access_token=xyz789; theme=dark";
        assert_eq!(extract_cookie(header, "access_token"), Some("xyz789"));
        assert_eq!(extract_cookie(header, "session_id"), Some("abc123"));
        assert_eq!(extract_cookie(header, "theme"), Some("dark"));
    }

    #[test]
    fn extract_cookie_missing_returns_none() {
        let header = "session_id=abc123; theme=dark";
        assert_eq!(extract_cookie(header, "access_token"), None);
    }

    #[test]
    fn extract_cookie_empty_header_returns_none() {
        assert_eq!(extract_cookie("", "session_id"), None);
    }

    #[test]
    fn extract_cookie_whitespace_around_cookies() {
        let header = " session_id=abc123 ; access_token=xyz789 ";
        assert_eq!(extract_cookie(header, "access_token"), Some("xyz789"));
        assert_eq!(extract_cookie(header, "session_id"), Some("abc123"));
    }

    // --- timing_safe_eq ---

    #[test]
    fn timing_safe_eq_identical_strings_returns_true() {
        assert!(timing_safe_eq("hello", "hello"));
    }

    #[test]
    fn timing_safe_eq_different_strings_returns_false() {
        assert!(!timing_safe_eq("hello", "world"));
    }

    #[test]
    fn timing_safe_eq_different_length_returns_false() {
        assert!(!timing_safe_eq("short", "longer-string"));
    }

    // --- parse_role ---

    #[test]
    fn parse_role_admin() {
        assert!(matches!(parse_role("admin"), Ok(UserRole::Admin)));
    }

    #[test]
    fn parse_role_manager() {
        assert!(matches!(parse_role("manager"), Ok(UserRole::Manager)));
    }

    #[test]
    fn parse_role_viewer() {
        assert!(matches!(parse_role("viewer"), Ok(UserRole::Viewer)));
    }

    #[test]
    fn parse_role_customer() {
        assert!(matches!(parse_role("customer"), Ok(UserRole::Customer)));
    }

    #[test]
    fn parse_role_unknown_returns_error() {
        let result = parse_role("superuser");
        assert!(result.is_err());
    }

    #[test]
    fn parse_role_empty_string_returns_error() {
        let result = parse_role("");
        assert!(result.is_err());
    }

    // --- Claims serialization roundtrip ---

    #[test]
    fn claims_serialization_roundtrip() {
        let claims = test_claims();
        let json = serde_json::to_string(&claims).unwrap();
        let deserialized: Claims = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.sub, claims.sub);
        assert_eq!(deserialized.email, claims.email);
        assert_eq!(deserialized.role, claims.role);
        assert_eq!(deserialized.exp, claims.exp);
        assert_eq!(deserialized.iat, claims.iat);
    }

    // --- Token with various roles ---

    #[test]
    fn access_token_roundtrip_with_each_role() {
        for role_name in &["admin", "manager", "viewer", "customer"] {
            let mut claims = test_claims();
            claims.role = role_name.to_string();
            let token = generate_access_token(&claims, TEST_SECRET).unwrap();
            let decoded = validate_token(&token, TEST_SECRET).unwrap();
            assert_eq!(decoded.role, *role_name);
        }
    }

    // --- Different secrets produce different tokens ---

    #[test]
    fn different_secrets_produce_different_tokens() {
        let claims = test_claims();
        let token_a = generate_access_token(&claims, "secret-a").unwrap();
        let token_b = generate_access_token(&claims, "secret-b").unwrap();
        assert_ne!(token_a, token_b);
    }

    // --- Token from one secret fails with another ---

    #[test]
    fn token_from_secret_a_fails_with_secret_b() {
        let claims = test_claims();
        let token = generate_access_token(&claims, "secret-a").unwrap();
        assert!(matches!(
            validate_token(&token, "secret-b"),
            Err(CoreError::Unauthorized)
        ));
    }
}
