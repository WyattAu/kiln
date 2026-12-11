use axum::extract::FromRef;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use ecom_auth::{Scope, parse_api_key_header, scopes_satisfied};
use ecom_core::CoreError;
use ecom_core::enums::UserRole;

use crate::config::Config;
use crate::state::AppState;

/// Constant-time string comparison to prevent timing attacks.
fn timing_safe_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        // Still do comparison to avoid length-based timing leak
        let _ = constant_time_eq::constant_time_eq(a.as_bytes(), b.as_bytes());
        return false;
    }
    constant_time_eq::constant_time_eq(a.as_bytes(), b.as_bytes())
}

/// Extract a cookie value from the raw `Cookie` header string.
pub(crate) fn extract_cookie<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|c| {
        let c = c.trim();
        c.strip_prefix(&format!("{name}="))
    })
}

fn parse_role(s: &str) -> Result<UserRole, CoreError> {
    match s {
        "admin" => Ok(UserRole::Admin),
        "manager" => Ok(UserRole::Manager),
        "viewer" => Ok(UserRole::Viewer),
        "customer" => Ok(UserRole::Customer),
        "vendor_staff" => Ok(UserRole::VendorStaff),
        "rider" => Ok(UserRole::Rider),
        _ => Err(CoreError::BadRequest(format!("Unknown role: {s}"))),
    }
}

/// Resolve token claims from Bearer header or cookie, validating the
/// session against the store when the token carries a `sid`.
///
/// Dual-validation window: legacy tokens (no `typ`, no `sid`) minted before
/// ecom-auth are accepted without a session check. Disable via
/// `AUTH_STRICT_TOKENS=1` after the cutover period.
async fn resolve_claims(parts: &Parts, state: &AppState) -> Result<ecom_auth::Claims, CoreError> {
    let secrets = state.token_secrets();
    let allow_legacy = std::env::var("AUTH_STRICT_TOKENS").map_or(true, |v| v != "1");

    let bearer_token = parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);

    let access_token = if let Some(tok) = bearer_token {
        tok
    } else {
        let cookie_header = parts
            .headers
            .get(axum::http::header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .ok_or(CoreError::Unauthorized)?;
        extract_cookie(cookie_header, "access_token")
            .ok_or(CoreError::Unauthorized)?
            .to_string()
    };

    let claims = ecom_auth::validate_access_token(&access_token, &secrets.session, allow_legacy)?;

    // Session-revocation check for typed tokens. Legacy tokens have no sid.
    if let Some(sid) = claims.sid.clone() {
        use ecom_auth::SessionStore as _;
        let live = state
            .auth_sessions()
            .get_session(&sid)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
        if live.is_none() {
            return Err(CoreError::Unauthorized);
        }
    }
    Ok(claims)
}

/// CSRF double-submit enforcement for cookie-authenticated mutating verbs.
fn enforce_csrf_if_cookie(parts: &Parts, used_bearer: bool) -> Result<(), CoreError> {
    if used_bearer {
        return Ok(());
    }
    let method = &parts.method;
    if matches!(
        method,
        &axum::http::Method::POST
            | &axum::http::Method::PUT
            | &axum::http::Method::PATCH
            | &axum::http::Method::DELETE
    ) {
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
            (Some(cookie), Some(header)) if timing_safe_eq(cookie, header) => Ok(()),
            _ => Err(CoreError::Forbidden("CSRF token mismatch".into())),
        }
    } else {
        Ok(())
    }
}

fn used_bearer(parts: &Parts) -> bool {
    parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer "))
}

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: String,
    pub email: String,
    pub role: UserRole,
    /// Vendor scoping from the token (`users.vendor_id` at issue time).
    /// `Some` for marketplace vendor staff — handlers must scope queries.
    pub vendor_id: Option<uuid::Uuid>,
    /// Session id when the token is a typed ecom-auth token.
    pub session_id: Option<String>,
}

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let app = AppState::from_ref(state);
        let claims = resolve_claims(parts, &app).await?;
        let role = parse_role(&claims.role)?;
        let was_bearer = used_bearer(parts);
        enforce_csrf_if_cookie(parts, was_bearer)?;
        Ok(Self {
            user_id: claims.sub,
            email: claims.email,
            role,
            vendor_id: claims.vendor_id.and_then(|v| v.parse().ok()),
            session_id: claims.sid,
        })
    }
}

/// Vendor-staff gate: only `vendor_staff` passes. Admins should use the
/// unscoped admin routes instead.
#[derive(Debug, Clone)]
pub struct RequireVendorStaff(pub AuthUser);

impl<S> FromRequestParts<S> for RequireVendorStaff
where
    S: Send + Sync,
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        if !auth.role.is_vendor_scoped() {
            return Err(CoreError::Forbidden("Vendor staff only".into()));
        }
        Ok(Self(auth))
    }
}

/// Resolved vendor scoping for a staff request: `Some(vendor_id)` when the
/// caller is vendor staff (queries MUST filter by it), `None` for full
/// admins/managers. Any other role is rejected.
#[derive(Debug, Clone)]
pub struct VendorScope(pub Option<uuid::Uuid>);

impl<S> FromRequestParts<S> for VendorScope
where
    S: Send + Sync,
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = AuthUser::from_request_parts(parts, state).await?;
        if auth.role.is_vendor_scoped() {
            return Ok(Self(auth.vendor_id));
        }
        if auth.role.is_admin_or_manager() {
            return Ok(Self(None));
        }
        Err(CoreError::Forbidden("Staff only".into()))
    }
}

/// Optional auth — extracts user if authenticated, None otherwise.
#[derive(Debug, Clone)]
pub struct MaybeUser(pub Option<AuthUser>);

impl<S> FromRequestParts<S> for MaybeUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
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

#[derive(Debug, Clone)]
pub struct RequireAdminOrManager(pub AuthUser);

/// Header-shape dispatch for the staff guards: `Authorization: ApiKey ...`
/// resolves the API-key principal (an `admin`-permission key maps to the
/// Admin role), anything else the session/JWT path. The 2026-12-09 finding:
/// admin routes rejected keys even with the admin permission because only
/// the session extractor was wired.
async fn resolve_staff_auth<S>(parts: &mut Parts, state: &S) -> Result<AuthUser, CoreError>
where
    S: Send + Sync,
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    let is_api_key = parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("ApiKey "));
    if !is_api_key {
        return AuthUser::from_request_parts(parts, state).await;
    }
    let key = ApiKeyAuth::from_request_parts(parts, state).await?;
    let is_admin = key.permissions.iter().any(|p| p == "admin");
    Ok(AuthUser {
        user_id: key.user_id.map(|u| u.to_string()).unwrap_or_default(),
        email: String::new(),
        role: if is_admin { UserRole::Admin } else { UserRole::Customer },
        vendor_id: None,
        session_id: None,
    })
}

impl<S> FromRequestParts<S> for RequireAdminOrManager
where
    S: Send + Sync,
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = resolve_staff_auth(parts, state).await?;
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
    AppState: FromRef<S>,
    Config: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let auth = resolve_staff_auth(parts, state).await?;
        if auth.role != UserRole::Admin {
            return Err(CoreError::Forbidden("Admin access required".into()));
        }
        Ok(Self(auth))
    }
}

/// API-key authentication. Usage in handlers:
///
/// ```ignore
/// let key: ApiKeyAuth = ApiKeyAuth::from_request_parts(...).await?;
/// key.require("products:read")?; // 403 when the scope is missing
/// ```
#[derive(Debug, Clone)]
pub struct ApiKeyAuth {
    pub key_id: uuid::Uuid,
    pub user_id: Option<uuid::Uuid>,
    pub permissions: Vec<String>,
}

impl ApiKeyAuth {
    /// Enforce a required scope (or the `admin` wildcard).
    pub fn require(&self, scope: &str) -> Result<(), CoreError> {
        if scopes_satisfied(&[Scope::new(scope)], &self.permissions) {
            Ok(())
        } else {
            Err(CoreError::Forbidden(format!(
                "API key missing required scope: {scope}"
            )))
        }
    }
}

impl<S> FromRequestParts<S> for ApiKeyAuth
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(CoreError::Unauthorized)?;
        let raw = parse_api_key_header(header)?;
        let app = AppState::from_ref(state);
        let key = app
            .api_keys()
            .find_active_by_raw_key(&raw)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .ok_or(CoreError::Unauthorized)?;
        app.api_keys().touch_last_used(key.id).await;
        Ok(Self {
            key_id: key.id,
            user_id: key.user_id,
            permissions: key.permissions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_cookie_single_cookie() {
        assert_eq!(
            extract_cookie("session_id=abc123", "session_id"),
            Some("abc123")
        );
    }

    #[test]
    fn extract_cookie_multiple_cookies() {
        let header = "session_id=abc123; access_token=xyz789; theme=dark";
        assert_eq!(extract_cookie(header, "access_token"), Some("xyz789"));
        assert_eq!(extract_cookie(header, "session_id"), Some("abc123"));
        assert_eq!(extract_cookie(header, "missing"), None);
    }

    #[test]
    fn extract_cookie_empty_header() {
        assert_eq!(extract_cookie("", "session_id"), None);
    }

    #[test]
    fn timing_safe_eq_basics() {
        assert!(timing_safe_eq("hello", "hello"));
        assert!(!timing_safe_eq("hello", "world"));
        assert!(!timing_safe_eq("short", "longer-string"));
    }

    #[test]
    fn parse_role_all_known_roles() {
        assert!(matches!(parse_role("admin"), Ok(UserRole::Admin)));
        assert!(matches!(parse_role("manager"), Ok(UserRole::Manager)));
        assert!(matches!(parse_role("viewer"), Ok(UserRole::Viewer)));
        assert!(matches!(parse_role("customer"), Ok(UserRole::Customer)));
        assert!(parse_role("superuser").is_err());
        assert!(parse_role("").is_err());
    }
}
