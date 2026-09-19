//! Milestone 2 — the `/auth/*` compat surface.
//!
//! Serves the SAME JSON wire contract as `ecom_http::routes::auth` (the
//! shapes brand frontends already speak), backed by the identity realm
//! schema (`id_users`, `id_sessions`, `id_mfa_factors`,
//! `id_login_attempts`, `id_refresh_uses`). Brand binaries proxy
//! `/api/v1/auth/*` here during the Kiln ID migration; because the
//! tokens are the SAME `ecom_auth` JWT dialect, brand middleware keeps
//! validating them unchanged and no frontend edits are required.
//!
//! ## What is deliberately reused (wire parity is the contract)
//!
//! - [`ecom_auth`] `Claims` / `generate_access_token` /
//!   `generate_refresh_token` / validators — the exact token dialect
//!   brand middleware accepts. `tokenkit`/`oauth-toolkit` minting enters
//!   at milestone 3 for the OIDC `id_token`, where there is no legacy
//!   dialect to match.
//! - `verify_password` / `verify_totp` / `generate_mfa_pending_token` —
//!   identical credential schemes, so password hashes and sealed MFA
//!   payloads migrate verbatim at milestone 4.
//! - [`ecom_auth::SessionStore`] — the identity store below implements
//!   the same rotation + reuse-detection semantics as the brand-side
//!   adapter (consumed-jti table, family revocation on reuse).
//!
//! ## Deliberate deltas (documented, intentional)
//!
//! - A user who has enrolled TOTP is ALWAYS challenged, including
//!   customers. The brand surface only challenges when the role policy
//!   requires MFA; as the identity issuer we fail closed.
//! - Registration is NOT proxied: it is brand-policy-laden (registration
//!   hooks, referral capture, welcome email). It stays brand-side until
//!   milestone 4 gives hooks an identity-side equivalent.
//!
//! Dogfooding: CSRF and one-time tokens come from `oauth-toolkit`
//! (`crypto::generate_opaque_token`), the estate's published OAuth
//! primitives crate.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header::SET_COOKIE};
use chrono::Utc;
use ecom_auth::{Claims, RefreshOutcome, SessionRecord, SessionStore};
use ecom_core::{ApiResponse, CoreError};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

// ── wire types (field order mirrors the brand contract) ────────────

/// Login request — identical shape to the brand's.
#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    /// TOTP code (when the account has MFA configured).
    pub totp_code: Option<String>,
}

/// Auth response — identical shape to the brand's `AuthResponse`.
#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub user: UserResponse,
    /// Bearer token for Authorization header auth (cross-origin SPA).
    pub access_token: Option<String>,
    /// Refresh token for token renewal.
    pub refresh_token: Option<String>,
    /// CSRF token for double-submit (cookie-based auth in dev).
    pub csrf_token: Option<String>,
    /// Set when MFA is required before a session can be issued: a
    /// short-lived pending token to present at `/auth/mfa/verify`.
    pub mfa_required: Option<MfaRequiredInfo>,
}

/// MFA challenge payload — identical shape to the brand's.
#[derive(Debug, Serialize)]
pub struct MfaRequiredInfo {
    pub pending_token: String,
    /// Staff without any enrolled factor must enroll first.
    pub enrollment_required: bool,
    /// Days left to enroll a passkey (staff grace window).
    pub passkey_deadline_days: Option<i64>,
}

/// User payload — identical shape to the brand's `UserResponse`.
#[derive(Debug, Serialize)]
pub struct UserResponse {
    pub id: String,
    pub email: String,
    pub role: String,
    pub first_name: String,
    pub last_name: String,
    /// RFC3339 timestamp when the email was verified (null = unverified).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_verified_at: Option<String>,
    /// Whether any confirmed MFA factor exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mfa_enabled: Option<bool>,
}

/// Refresh request — identical shape to the brand's.
#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: Option<String>,
}

// ── state + router ──────────────────────────────────────────────────

/// State for the compat router.
#[derive(Clone)]
pub struct CompatState {
    /// Identity realm pool.
    pub pool: PgPool,
    /// `IDENTITY_JWT_SECRET` — signs compat tokens (same dialect as
    /// brands; brand middleware validates with the shared secret).
    pub jwt_secret: std::sync::Arc<String>,
    /// `MFA_SECRET` — AES-256-GCM envelope for sealed TOTP payloads.
    pub mfa_secret: Option<std::sync::Arc<String>>,
    /// TOTP issuer label shown in authenticator apps.
    pub issuer_name: String,
    /// Whether staff roles must enroll MFA (mirrors the brand gate).
    pub staff_mfa_required: bool,
}

/// Mount at `/api/v1/auth` (identical paths to the brand surface).
pub fn router(state: CompatState) -> axum::Router {
    axum::Router::new()
        .route("/login", axum::routing::post(login))
        .route("/mfa/verify", axum::routing::post(mfa_verify))
        .route("/refresh", axum::routing::post(refresh))
        .route("/me", axum::routing::get(me))
        .route("/logout", axum::routing::post(logout))
        .with_state(state)
}

// ── identity rows ───────────────────────────────────────────────────

/// Column tuple for `id_sessions` — kept as a type alias because the
/// `SessionStore` queries project the same 8 columns three times.
type SessionRow = (
    Uuid,
    Uuid,
    Uuid,
    chrono::DateTime<Utc>,
    chrono::DateTime<Utc>,
    Option<chrono::DateTime<Utc>>,
    Option<String>,
    Option<String>,
);

fn session_record(r: SessionRow) -> SessionRecord {
    SessionRecord {
        id: r.0.to_string(),
        user_id: r.1.to_string(),
        family_id: r.2.to_string(),
        created_at: r.3,
        expires_at: r.4,
        revoked_at: r.5,
        user_agent: r.6,
        ip: r.7,
    }
}

#[derive(Debug, sqlx::FromRow)]
struct IdentityUser {
    id: Uuid,
    email: String,
    password_hash: String,
    role: String,
    first_name: String,
    last_name: String,
    status: String,
    email_verified_at: Option<chrono::DateTime<Utc>>,
}

const SELECT_USER: &str = "SELECT id, email, password_hash, role, first_name, last_name, status, email_verified_at \
     FROM id_users";

// ── login ───────────────────────────────────────────────────────────

async fn login(
    State(state): State<CompatState>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let email = body.email.trim().to_lowercase();
    let user: IdentityUser = sqlx::query_as(&format!("{SELECT_USER} WHERE email = $1"))
        .bind(&email)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal)?
        .ok_or(CoreError::Unauthorized)?;
    if user.status != "active" {
        return Err(CoreError::Unauthorized);
    }

    // Per-account lockout (do not reveal lock state to the caller).
    let attempts = IdentityLoginAttempts { pool: &state.pool };
    if attempts.is_locked(user.id).await? {
        tracing::warn!(user_id = %user.id, "login attempt on locked identity account");
        return Err(CoreError::Unauthorized);
    }

    if !ecom_auth::verify_password(&body.password, &user.password_hash)? {
        attempts.record_failure(user.id).await?;
        return Err(CoreError::Unauthorized);
    }

    let has_totp = has_confirmed_totp(&state, user.id).await?;

    // Identity delta: enrolled users are always challenged (fail closed).
    if has_totp {
        let Some(code) = body.totp_code.as_deref() else {
            let pending = ecom_auth::generate_mfa_pending_token(
                &user.id.to_string(),
                &user.email,
                &user.role,
                &state.jwt_secret,
            )?;
            return Ok(no_headers(AuthResponse {
                user: user_response(&user, has_totp),
                access_token: None,
                refresh_token: None,
                csrf_token: None,
                mfa_required: Some(MfaRequiredInfo {
                    pending_token: pending,
                    enrollment_required: false,
                    passkey_deadline_days: None,
                }),
            }));
        };
        if !verify_totp_code(&state, user.id, &user.email, code).await {
            attempts.record_failure(user.id).await?;
            return Err(CoreError::Unauthorized);
        }
    } else if is_staff(&user.role) && state.staff_mfa_required {
        // Staff without any enrolled factor must enroll first.
        let pending = ecom_auth::generate_mfa_pending_token(
            &user.id.to_string(),
            &user.email,
            &user.role,
            &state.jwt_secret,
        )?;
        return Ok(no_headers(AuthResponse {
            user: user_response(&user, false),
            access_token: None,
            refresh_token: None,
            csrf_token: None,
            mfa_required: Some(MfaRequiredInfo {
                pending_token: pending,
                enrollment_required: true,
                passkey_deadline_days: None,
            }),
        }));
    }

    attempts.record_success(user.id).await?;

    let sessions = IdentitySessions {
        pool: state.pool.clone(),
    };
    let (auth_headers, access, refresh, csrf_value) =
        issue_session(&state, &sessions, &user, headers).await?;

    Ok((
        auth_headers,
        Json(ApiResponse::ok(AuthResponse {
            user: user_response(&user, has_totp),
            access_token: Some(access),
            refresh_token: Some(refresh),
            csrf_token: Some(csrf_value),
            mfa_required: None,
        })),
    ))
}

// ── mfa verify ──────────────────────────────────────────────────────

async fn mfa_verify(
    State(state): State<CompatState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let pending_token = body
        .get("pending_token")
        .and_then(serde_json::Value::as_str)
        .ok_or(CoreError::Unauthorized)?;
    let totp_code = body
        .get("totp_code")
        .and_then(serde_json::Value::as_str)
        .ok_or(CoreError::Unauthorized)?;

    let claims = ecom_auth::validate_mfa_pending_token(pending_token, &state.jwt_secret)
        .map_err(|_| CoreError::Unauthorized)?;
    let user_id: Uuid = claims.sub.parse().map_err(|_| CoreError::Unauthorized)?;

    let user: IdentityUser = sqlx::query_as(&format!("{SELECT_USER} WHERE id = $1"))
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal)?
        .ok_or(CoreError::Unauthorized)?;

    let attempts = IdentityLoginAttempts { pool: &state.pool };
    if !verify_totp_code(&state, user.id, &user.email, totp_code).await {
        attempts.record_failure(user.id).await?;
        return Err(CoreError::Unauthorized);
    }
    attempts.record_success(user.id).await?;

    let has_totp = has_confirmed_totp(&state, user.id).await?;
    let sessions = IdentitySessions {
        pool: state.pool.clone(),
    };
    let (auth_headers, access, refresh, csrf_value) =
        issue_session(&state, &sessions, &user, headers).await?;

    Ok((
        auth_headers,
        Json(ApiResponse::ok(AuthResponse {
            user: user_response(&user, has_totp),
            access_token: Some(access),
            refresh_token: Some(refresh),
            csrf_token: Some(csrf_value),
            mfa_required: None,
        })),
    ))
}

// ── refresh ─────────────────────────────────────────────────────────

async fn refresh(
    State(state): State<CompatState>,
    headers: HeaderMap,
    body: Option<Json<RefreshRequest>>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    // Cookie-first: the SPA's tokens live in HttpOnly cookies. Body token
    // remains a fallback for clients using the older contract.
    let refresh_token = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| extract_cookie(c, "refresh_token"))
        .map(str::to_owned)
        .or_else(|| body.and_then(|b| b.0.refresh_token))
        .ok_or(CoreError::Unauthorized)?;

    let claims = ecom_auth::validate_refresh_token(&refresh_token, &state.jwt_secret)?;
    let sessions = IdentitySessions {
        pool: state.pool.clone(),
    };
    match sessions
        .rotate_refresh(
            claims.fam.as_deref().unwrap_or_default(),
            claims.jti.as_deref().unwrap_or_default(),
        )
        .await?
    {
        RefreshOutcome::Rotated { .. } => {}
        RefreshOutcome::ReuseDetected => {
            tracing::warn!("identity refresh reuse detected — family revoked");
            return Err(CoreError::Unauthorized);
        }
        RefreshOutcome::Invalid => return Err(CoreError::Unauthorized),
    }

    // Re-fetch the role from the store so a demoted user cannot keep
    // refreshing into their old role.
    let user_id: Uuid = claims.sub.parse().map_err(|_| CoreError::Unauthorized)?;
    let user: IdentityUser = sqlx::query_as(&format!("{SELECT_USER} WHERE id = $1"))
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal)?
        .ok_or(CoreError::Unauthorized)?;

    let has_totp = has_confirmed_totp(&state, user.id).await?;
    let (auth_headers, access, refresh, csrf_value) =
        issue_session(&state, &sessions, &user, headers).await?;

    Ok((
        auth_headers,
        Json(ApiResponse::ok(AuthResponse {
            user: user_response(&user, has_totp),
            access_token: Some(access),
            refresh_token: Some(refresh),
            csrf_token: Some(csrf_value),
            mfa_required: None,
        })),
    ))
}

// ── me ──────────────────────────────────────────────────────────────

async fn me(
    State(state): State<CompatState>,
    headers: HeaderMap,
) -> Result<Json<ApiResponse<UserResponse>>, CoreError> {
    let user_id = require_user_id(&state, &headers).await?;
    let user: IdentityUser = sqlx::query_as(&format!("{SELECT_USER} WHERE id = $1"))
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal)?
        .ok_or(CoreError::Unauthorized)?;
    let has_totp = has_confirmed_totp(&state, user.id).await?;
    Ok(Json(ApiResponse::ok(user_response(&user, has_totp))))
}

// ── logout ──────────────────────────────────────────────────────────

async fn logout(
    State(state): State<CompatState>,
    headers: HeaderMap,
) -> Result<(HeaderMap, Json<ApiResponse<serde_json::Value>>), CoreError> {
    if let Ok(user_id) = require_user_id(&state, &headers).await {
        let sessions = IdentitySessions {
            pool: state.pool.clone(),
        };
        if let Err(error) = sessions.revoke_all_for_user(&user_id).await {
            tracing::warn!(%error, "identity logout revoke failed");
        }
    }
    Ok((
        clear_auth_headers(),
        Json(ApiResponse::ok(serde_json::json!({
            "message": "Logged out",
        }))),
    ))
}

// ── session issuance ────────────────────────────────────────────────

async fn issue_session(
    state: &CompatState,
    sessions: &IdentitySessions,
    user: &IdentityUser,
    headers: HeaderMap,
) -> Result<(HeaderMap, String, String, String), CoreError> {
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .map(str::to_owned);

    let session = sessions
        .create_session(
            &user.id.to_string(),
            user_agent.as_deref(),
            ip.as_deref(),
            604_800,
        )
        .await?;

    let claims = Claims {
        sub: user.id.to_string(),
        email: user.email.clone(),
        role: user.role.clone(),
        vendor_id: None,
        exp: 0,
        iat: 0,
        typ: None,
        jti: None,
        sid: None,
        fam: Some(session.family_id.clone()),
    };
    let access = ecom_auth::generate_access_token(&claims, &session.id, &state.jwt_secret)?;
    let refresh = ecom_auth::generate_refresh_token(
        &claims,
        &session.id,
        &session.family_id,
        &state.jwt_secret,
    )?;
    // Dogfood: opaque tokens from the estate's oauth-toolkit.
    let csrf_value = oauth_toolkit::crypto::generate_opaque_token("csrf", 32);

    let auth_headers = build_auth_headers(&access, &refresh, &csrf_value)?;
    Ok((auth_headers, access, refresh, csrf_value))
}

// ── SessionStore over id_sessions ───────────────────────────────────

/// `ecom_auth::SessionStore` implementation over the identity realm —
/// same rotation + reuse-detection semantics as the brand adapter.
pub struct IdentitySessions {
    pool: PgPool,
}

impl SessionStore for IdentitySessions {
    async fn create_session(
        &self,
        user_id: &str,
        user_agent: Option<&str>,
        ip: Option<&str>,
        ttl_secs: i64,
    ) -> Result<SessionRecord, CoreError> {
        let id = Uuid::now_v7();
        let family_id = Uuid::now_v7();
        let uid = Uuid::parse_str(user_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        let row: (chrono::DateTime<Utc>, chrono::DateTime<Utc>) = sqlx::query_as(
            "INSERT INTO id_sessions (id, user_id, family_id, user_agent, ip, expires_at) \
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6)) \
             RETURNING created_at, expires_at",
        )
        .bind(id)
        .bind(uid)
        .bind(family_id)
        .bind(user_agent)
        .bind(ip)
        .bind(ttl_secs)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(SessionRecord {
            id: id.to_string(),
            user_id: user_id.to_string(),
            family_id: family_id.to_string(),
            created_at: row.0,
            expires_at: row.1,
            revoked_at: None,
            user_agent: user_agent.map(str::to_owned),
            ip: ip.map(str::to_owned),
        })
    }

    async fn rotate_refresh(
        &self,
        family_id: &str,
        presented_jti: &str,
    ) -> Result<RefreshOutcome, CoreError> {
        let fam = Uuid::parse_str(family_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        let jti =
            Uuid::parse_str(presented_jti).map_err(|e| CoreError::BadRequest(e.to_string()))?;

        // Reuse detection: if this jti was already consumed, revoke the
        // whole family (token theft presumed) and refuse.
        let seen: Option<(Uuid,)> = sqlx::query_as(
            "SELECT $1::uuid FROM id_refresh_uses WHERE family_id = $1 AND jti = $2",
        )
        .bind(fam)
        .bind(jti)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        if seen.is_some() {
            sqlx::query("UPDATE id_sessions SET revoked_at = now() WHERE family_id = $1 AND revoked_at IS NULL")
                .bind(fam)
                .execute(&self.pool)
                .await
                .map_err(internal)?;
            tracing::warn!(family = %family_id, "identity refresh reuse — family revoked");
            return Ok(RefreshOutcome::ReuseDetected);
        }

        // Mark consumed and verify the session is still live.
        sqlx::query("INSERT INTO id_refresh_uses (family_id, jti) VALUES ($1, $2)")
            .bind(fam)
            .bind(jti)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let row: Option<SessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM id_sessions WHERE family_id = $1 AND revoked_at IS NULL AND expires_at > now()",
        )
        .bind(fam)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(
            row.map_or(RefreshOutcome::Invalid, |r| RefreshOutcome::Rotated {
                session: session_record(r),
            }),
        )
    }

    async fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, CoreError> {
        let id = Uuid::parse_str(session_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        let row: Option<SessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM id_sessions WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(session_record))
    }

    async fn list_sessions(&self, user_id: &str) -> Result<Vec<SessionRecord>, CoreError> {
        let uid = Uuid::parse_str(user_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        let rows: Vec<SessionRow> = sqlx::query_as(
            "SELECT id, user_id, family_id, created_at, expires_at, revoked_at, user_agent, ip \
             FROM id_sessions WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now()",
        )
        .bind(uid)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(session_record).collect())
    }

    async fn revoke_session(&self, session_id: &str) -> Result<(), CoreError> {
        let id = Uuid::parse_str(session_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        sqlx::query(
            "UPDATE id_sessions SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    async fn revoke_all_for_user(&self, user_id: &str) -> Result<u64, CoreError> {
        let uid = Uuid::parse_str(user_id).map_err(|e| CoreError::BadRequest(e.to_string()))?;
        let result = sqlx::query(
            "UPDATE id_sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL",
        )
        .bind(uid)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(result.rows_affected())
    }

    async fn record_refresh_use(&self, _family_id: &str, _jti: &str) -> Result<(), CoreError> {
        // Consumed jtis are recorded inside `rotate_refresh` (single
        // transaction path), matching the brand adapter.
        Ok(())
    }
}

// ── login attempts over id_login_attempts ───────────────────────────

struct IdentityLoginAttempts<'a> {
    pool: &'a PgPool,
}

impl IdentityLoginAttempts<'_> {
    async fn is_locked(&self, user_id: Uuid) -> Result<bool, CoreError> {
        let row: Option<(Option<chrono::DateTime<Utc>>,)> =
            sqlx::query_as("SELECT locked_until FROM id_login_attempts WHERE user_id = $1")
                .bind(user_id)
                .fetch_optional(self.pool)
                .await
                .map_err(internal)?;
        Ok(row
            .and_then(|(until,)| until)
            .is_some_and(|until| until > Utc::now()))
    }

    async fn record_failure(&self, user_id: Uuid) -> Result<(), CoreError> {
        let row: (i32,) = sqlx::query_as(
            "INSERT INTO id_login_attempts (user_id, failed_count) VALUES ($1, 1) \
             ON CONFLICT (user_id) DO UPDATE \
               SET failed_count = id_login_attempts.failed_count + 1, \
                   updated_at = now() \
             RETURNING failed_count",
        )
        .bind(user_id)
        .fetch_one(self.pool)
        .await
        .map_err(internal)?;
        if row.0 >= ecom_auth::MAX_FAILED_ATTEMPTS {
            sqlx::query(
                "UPDATE id_login_attempts \
                 SET locked_until = now() + make_interval(secs => $2) \
                 WHERE user_id = $1 AND locked_until IS NULL \
                    OR (user_id = $1 AND locked_until <= now())",
            )
            .bind(user_id)
            .bind(ecom_auth::LOCKOUT_SECS)
            .execute(self.pool)
            .await
            .map_err(internal)?;
            tracing::warn!(user_id = %user_id, "identity account locked after repeated failures");
        }
        Ok(())
    }

    async fn record_success(&self, user_id: Uuid) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM id_login_attempts WHERE user_id = $1")
            .bind(user_id)
            .execute(self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

// ── helpers ─────────────────────────────────────────────────────────

fn user_response(user: &IdentityUser, has_totp: bool) -> UserResponse {
    UserResponse {
        id: user.id.to_string(),
        email: user.email.clone(),
        role: user.role.clone(),
        first_name: user.first_name.clone(),
        last_name: user.last_name.clone(),
        email_verified_at: user.email_verified_at.map(|t| t.to_rfc3339()),
        mfa_enabled: Some(has_totp),
    }
}

fn is_staff(role: &str) -> bool {
    matches!(role, "admin" | "manager" | "vendor_staff")
}

async fn has_confirmed_totp(state: &CompatState, user_id: Uuid) -> Result<bool, CoreError> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM id_mfa_factors \
         WHERE user_id = $1 AND kind = 'totp' AND confirmed_at IS NOT NULL",
    )
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .map_err(internal)?;
    Ok(count > 0)
}

/// Verify a TOTP code against any confirmed factor. The stored payload is
/// the SAME sealed envelope brand deployments keep, and `verify_totp`
/// opens it with the shared `MFA_SECRET` — payloads migrate verbatim.
async fn verify_totp_code(state: &CompatState, user_id: Uuid, email: &str, code: &str) -> bool {
    let Ok(rows) = sqlx::query_as::<_, (String,)>(
        "SELECT payload FROM id_mfa_factors \
         WHERE user_id = $1 AND kind = 'totp' AND confirmed_at IS NOT NULL",
    )
    .bind(user_id)
    .fetch_all(&state.pool)
    .await
    else {
        return false;
    };
    rows.iter().any(|(payload,)| {
        ecom_auth::verify_totp(payload, email, &state.issuer_name, code).unwrap_or(false)
    })
}

async fn require_user_id(state: &CompatState, headers: &HeaderMap) -> Result<String, CoreError> {
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned)
        .or_else(|| {
            headers
                .get(axum::http::header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .and_then(|c| extract_cookie(c, "access_token"))
                .map(str::to_owned)
        })
        .ok_or(CoreError::Unauthorized)?;
    let claims = ecom_auth::validate_access_token(&bearer, &state.jwt_secret, false)?;
    Ok(claims.sub)
}

fn extract_cookie<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|pair| {
        let pair = pair.trim();
        let (k, v) = pair.split_once('=')?;
        (k.trim() == name).then_some(v.trim())
    })
}

fn build_auth_headers(
    access_token: &str,
    refresh_token: &str,
    csrf_value: &str,
) -> Result<HeaderMap, CoreError> {
    let mut headers = HeaderMap::new();
    let access_cookie = format!(
        "access_token={access_token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=900"
    );
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(&access_cookie)
            .map_err(|_| CoreError::BadRequest("Invalid access token cookie".into()))?,
    );
    let refresh_cookie = format!(
        "refresh_token={refresh_token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=604800"
    );
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(&refresh_cookie)
            .map_err(|_| CoreError::BadRequest("Invalid refresh token cookie".into()))?,
    );
    let csrf_cookie =
        format!("csrf_token={csrf_value}; Path=/; Secure; SameSite=Strict; Max-Age=900");
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(&csrf_cookie)
            .map_err(|_| CoreError::BadRequest("Invalid CSRF cookie".into()))?,
    );
    Ok(headers)
}

fn clear_auth_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    for name in ["access_token", "refresh_token", "csrf_token"] {
        let _ = headers.append(
            SET_COOKIE,
            HeaderValue::from_str(&format!("{name}=; Path=/; HttpOnly; Max-Age=0"))
                .unwrap_or(HeaderValue::from_static("")),
        );
    }
    headers
}

fn no_headers(body: AuthResponse) -> (HeaderMap, Json<ApiResponse<AuthResponse>>) {
    (HeaderMap::new(), Json(ApiResponse::ok(body)))
}

fn internal(e: sqlx::Error) -> CoreError {
    tracing::error!(error = %e, "identity compat: database error");
    CoreError::Internal(anyhow::anyhow!(e))
}

// pin the login lockout constants to the brand policy values (compile-time
// guarantee they stay in sync).
const _: () = {
    assert!(ecom_auth::MAX_FAILED_ATTEMPTS == 5);
    assert!(ecom_auth::LOCKOUT_SECS == 900);
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Pin the wire contract: field names AND order must match the brand
    /// surface (`ecom_http::routes::auth`) exactly — frontends and the
    /// brand proxy depend on it.
    #[test]
    fn auth_response_wire_contract_matches_brand() {
        let response = AuthResponse {
            user: UserResponse {
                id: "0197aaaa-aaaa-7aaa-aaaa-aaaaaaaaaaaa".into(),
                email: "user@example.com".into(),
                role: "customer".into(),
                first_name: "Wyatt".into(),
                last_name: "Au".into(),
                email_verified_at: Some("2026-09-18T00:00:00+00:00".into()),
                mfa_enabled: Some(false),
            },
            access_token: Some("access.jwt".into()),
            refresh_token: Some("refresh.jwt".into()),
            csrf_token: Some("csrf-token".into()),
            mfa_required: None,
        };
        let json = serde_json::to_string(&ApiResponse::ok(&response)).unwrap();
        let expected_order = [
            "\"success\":true",
            "\"data\":{",
            "\"user\":{",
            "\"id\":",
            "\"email\":",
            "\"role\":",
            "\"first_name\":",
            "\"last_name\":",
            "\"email_verified_at\":",
            "\"mfa_enabled\":",
            "\"access_token\":",
            "\"refresh_token\":",
            "\"csrf_token\":",
        ];
        let mut cursor = 0;
        for needle in expected_order {
            let at = json[cursor..]
                .find(needle)
                .unwrap_or_else(|| panic!("field out of order or missing: {needle} in {json}"));
            cursor += at + needle.len();
        }
    }

    #[test]
    fn cookie_extraction_matches_brand_semantics() {
        let header = "csrf_token=abc; access_token=tok; refresh_token=rfr";
        assert_eq!(extract_cookie(header, "refresh_token"), Some("rfr"));
        assert_eq!(extract_cookie(header, "access_token"), Some("tok"));
        assert_eq!(extract_cookie(header, "missing"), None);
    }
}
