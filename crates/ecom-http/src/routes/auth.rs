use axum::Json;
use axum::extract::{Path, State};
use axum::http::header::{HeaderMap, HeaderValue, SET_COOKIE};
use ecom_auth::{
    self, Claims, MfaGate, RefreshOutcome, SessionStore, evaluate_mfa_gate, policy_for,
    validate_password_policy,
};

use ecom_core::ApiResponse;
use ecom_core::CoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, MaybeUser, extract_cookie};
use crate::state::AppState;
use sha2::Digest;

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    /// TOTP code (when the account has MFA configured).
    pub totp_code: Option<String>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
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

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MfaRequiredInfo {
    pub pending_token: String,
    /// Staff without any enrolled factor must enroll first.
    pub enrollment_required: bool,
    /// Days left to enroll a passkey (staff grace window).
    pub passkey_deadline_days: Option<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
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

fn random_token() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    std::iter::repeat_with(|| format!("{:02x}", rng.random::<u8>()))
        .take(32)
        .collect()
}

/// Create a session and mint a full typed access/refresh pair.
#[allow(clippy::too_many_arguments)]
async fn issue_session(
    state: &AppState,
    user_id: &str,
    email: &str,
    role: &str,
    vendor_id: Option<uuid::Uuid>,
    user_agent: Option<&str>,
    ip: Option<&str>,
) -> Result<(HeaderMap, String, String, String), CoreError> {
    let policy = policy_for(parse_user_role(role)?);
    let session = state
        .auth_sessions()
        .create_session(user_id, user_agent, ip, policy.refresh_ttl_secs)
        .await?;
    let claims = Claims {
        sub: user_id.to_string(),
        email: email.to_string(),
        role: role.to_string(),
        vendor_id: vendor_id.map(|v| v.to_string()),
        exp: 0,
        iat: 0,
        typ: None,
        jti: None,
        sid: None,
        fam: Some(session.family_id.clone()),
    };
    let secrets = state.token_secrets();
    let access = ecom_auth::generate_access_token(&claims, &session.id, &secrets.session)?;
    let refresh = ecom_auth::generate_refresh_token(
        &claims,
        &session.id,
        &session.family_id,
        &secrets.session,
    )?;
    let csrf_value = random_token();
    let headers = build_auth_headers(&access, &refresh, &csrf_value)?;
    Ok((headers, access, refresh, csrf_value))
}

#[allow(clippy::too_many_lines)]
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Session issued (tokens in body + HttpOnly cookies)",
         body = ecom_core::ApiResponse<AuthResponse>),
        (status = 401, description = "Invalid credentials or locked account"),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let repo = state.user_repo();
    let email = normalize_email(&body.email);
    let user = repo
        .find_by_email(&email)
        .await?
        .ok_or(CoreError::Unauthorized)?;

    // Per-account lockout (do not reveal lock state to the caller).
    if state.login_attempts().is_locked(user.id).await? {
        tracing::warn!(user_id = %user.id, "login attempt on locked account");
        return Err(CoreError::Unauthorized);
    }

    if !ecom_auth::verify_password(&body.password, &user.password_hash)? {
        state.login_attempts().record_failure(user.id).await?;
        return Err(CoreError::Unauthorized);
    }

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

    let role = parse_user_role(&user.role)?;
    let policy = policy_for(role);
    let (has_totp, _has_passkey) = state.mfa().enrollment_state(user.id).await?;

    // Inline TOTP (when the client already collected a code).
    // When policy.mfa_required is false (STAFF_MFA_REQUIRED=false), skip
    // the MFA challenge entirely even if TOTP is enrolled.
    if has_totp && policy.mfa_required {
        let Some(code) = body.totp_code.as_deref() else {
            let pending = ecom_auth::generate_mfa_pending_token(
                &user.id.to_string(),
                &user.email,
                &user.role,
                &state.token_secrets().session,
            )?;
            return Ok(clear_with_json(AuthResponse {
                user: user_response(&user),
                access_token: None,
                refresh_token: None,
                csrf_token: None,
                mfa_required: Some(MfaRequiredInfo {
                    pending_token: pending,
                    enrollment_required: false,
                    passkey_deadline_days: policy.passkey_grace_days,
                }),
            }));
        };
        let factors = state.mfa().confirmed_factors(user.id, &["totp"]).await?;
        let ok = factors.iter().any(|f| {
            ecom_auth::verify_totp(
                &f.payload,
                &user.email,
                &state.brand_config().brand.name,
                code,
            )
            .unwrap_or(false)
        });
        if !ok {
            state.login_attempts().record_failure(user.id).await?;
            return Err(CoreError::Unauthorized);
        }
    } else {
        // No TOTP configured, or MFA disabled by policy — evaluate the gate.
        match evaluate_mfa_gate(policy, has_totp, false) {
            MfaGate::EnrollmentRequired {
                passkey_deadline_days,
            } => {
                let pending = ecom_auth::generate_mfa_pending_token(
                    &user.id.to_string(),
                    &user.email,
                    &user.role,
                    &state.token_secrets().session,
                )?;
                return Ok(clear_with_json(AuthResponse {
                    user: user_response(&user),
                    access_token: None,
                    refresh_token: None,
                    csrf_token: None,
                    mfa_required: Some(MfaRequiredInfo {
                        pending_token: pending,
                        enrollment_required: true,
                        passkey_deadline_days,
                    }),
                }));
            }
            MfaGate::Challenge | MfaGate::NotRequired => {}
        }
    }

    state.login_attempts().record_success(user.id).await?;
    repo.update_last_login(user.id).await?;

    let (auth_headers, access, refresh, csrf_value) = issue_session(
        &state,
        &user.id.to_string(),
        &user.email,
        &user.role,
        user.vendor_id,
        user_agent.as_deref(),
        ip.as_deref(),
    )
    .await?;

    // Identity stitching: link the visitor cookie to this account
    if let Some(vid) = visitor_id_from_headers(&headers) {
        let _ = ecom_db::repositories::identity_links::link_visitor_to_customer(
            state.pool(),
            &vid,
            user.id,
            "login",
            0.95,
        )
        .await;
    }

    let body = AuthResponse {
        user: user_response(&user),
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
        mfa_required: None,
    };

    Ok((auth_headers, Json(ApiResponse::ok(body))))
}

fn user_response(user: &ecom_db::repositories::user_repo::UserRow) -> UserResponse {
    UserResponse {
        id: user.id.to_string(),
        email: user.email.clone(),
        role: user.role.clone(),
        first_name: user.first_name.clone(),
        last_name: user.last_name.clone(),
        email_verified_at: user.email_verified_at.map(|t| t.to_rfc3339()),
        mfa_enabled: None,
    }
}

fn clear_with_json(body: AuthResponse) -> (HeaderMap, Json<ApiResponse<AuthResponse>>) {
    (HeaderMap::new(), Json(ApiResponse::ok(body)))
}

fn parse_user_role(s: &str) -> Result<ecom_core::enums::UserRole, CoreError> {
    match s {
        "admin" => Ok(ecom_core::enums::UserRole::Admin),
        "vendor_staff" => Ok(ecom_core::enums::UserRole::VendorStaff),
        "rider" => Ok(ecom_core::enums::UserRole::Rider),
        "manager" => Ok(ecom_core::enums::UserRole::Manager),
        "viewer" => Ok(ecom_core::enums::UserRole::Viewer),
        "customer" => Ok(ecom_core::enums::UserRole::Customer),
        _ => Err(CoreError::Internal(anyhow::anyhow!("unknown role: {s}"))),
    }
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

/// Normalize an email address: trim surrounding whitespace and lowercase.
fn normalize_email(s: &str) -> String {
    s.trim().to_lowercase()
}
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/register",
    tag = "auth",
    request_body = RegisterRequest,
    responses(
        (status = 200, description = "Account created; verification email queued",
         body = ecom_core::ApiResponse<UserResponse>),
        (status = 409, description = "Email already registered"),
    )
)]
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RegisterRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let repo = state.user_repo();

    let email = normalize_email(&body.email);
    if email.is_empty() || body.password.is_empty() {
        return Err(CoreError::Validation(
            "Email and password are required".into(),
        ));
    }
    validate_password_policy(&body.password)?;

    let password_hash = ecom_auth::hash_password(&body.password)?;

    // Names are optional on the frontend; trim and default to empty strings.
    let first = body.first_name.trim().to_string();
    let last = body.last_name.trim().to_string();

    let user = repo
        .create(
            &email,
            &password_hash,
            // Customers register as customers (staff roles are assigned
            // out-of-band); 'viewer' was a pre-ecom-auth artifact.
            "customer",
            &first,
            &last,
        )
        .await?;

    repo.update_last_login(user.id).await?;

    link_guest_orders_and_retroactive_cashback(&state, &email, user.id).await;

    // Issue a verification email (non-blocking; unverified accounts can
    // still browse and checkout — verification gates only email changes).
    let secrets = state.token_secrets();
    if let Ok(vtoken) =
        ecom_auth::generate_email_verification_token(&user.id.to_string(), &secrets.verification)
    {
        let base_url = state.config().public_base_url.clone();
        let link = format!("{base_url}/account/verify-email?token={vtoken}");
        if let Some(sender) = state.email_sender() {
            let html = format!(
                "<html><body><h2>Welcome to {}</h2><p>Confirm your email address:</p><p><a href='{link}'>{link}</a></p><p>This link expires in 24 hours.</p></body></html>",
                state.brand_config().brand.name
            );
            if let Err(e) = sender.send(&user.email, "Verify your email", &html).await {
                tracing::warn!(error = %e, "failed to send verification email");
            }
        }
    }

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

    let (auth_headers, access, refresh, csrf_value) = issue_session(
        &state,
        &user.id.to_string(),
        &user.email,
        &user.role,
        user.vendor_id,
        user_agent.as_deref(),
        ip.as_deref(),
    )
    .await?;

    let resp = AuthResponse {
        user: user_response(&user),
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
        mfa_required: None,
    };

    Ok((auth_headers, Json(ApiResponse::ok(resp))))
}

/// Link historical guest orders to a new account and credit any
/// retroactive 10% crypto cashback for already-paid crypto orders.
/// Warn-only: registration must never fail over attribution bookkeeping.
async fn link_guest_orders_and_retroactive_cashback(
    state: &AppState,
    email: &str,
    user_id: uuid::Uuid,
) {
    match state.order_repo().link_guest_orders(email, user_id).await {
        Ok(0) => {}
        Ok(n) => {
            tracing::info!(user_id = %user_id, linked = n, "guest orders linked at registration");
            let orders = match state
                .order_repo()
                .paid_crypto_orders_without_cashback(user_id)
                .await
            {
                Ok(orders) => orders,
                Err(e) => {
                    tracing::warn!(error = %e, user_id = %user_id, "retroactive cashback lookup failed");
                    return;
                }
            };
            for (order_id, order_number, total) in orders {
                let cashback = (total * rust_decimal::Decimal::new(10, 2)).round_dp(2);
                if cashback <= rust_decimal::Decimal::ZERO {
                    continue;
                }
                if let Err(e) = state
                    .store_credit()
                    .issue(
                        user_id,
                        cashback,
                        "crypto_cashback_10pct",
                        Some(order_id),
                        None,
                        Some(&format!(
                            "10% cashback for crypto order {order_number} (retroactive — order was guest checkout)"
                        )),
                    )
                    .await
                {
                    tracing::warn!(error = %e, order_id = %order_id, "retroactive crypto cashback failed");
                } else {
                    tracing::info!(user_id = %user_id, order_id = %order_id, cashback = %cashback, "retroactive crypto cashback credited");
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, user_id = %user_id, "guest order linking failed");
        }
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RefreshRequest {
    pub refresh_token: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/refresh",
    tag = "auth",
    request_body = Option<RefreshRequest>,
    responses(
        (status = 200, description = "Rotated session (cookie-first; body fallback)",
         body = ecom_core::ApiResponse<AuthResponse>),
        (status = 401, description = "Refresh token invalid/reused — family revoked"),
    )
)]
pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<RefreshRequest>>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    // Cookie-first: the SPA's tokens live in HttpOnly cookies (JS cannot read
    // them to send in the body). Body token remains a fallback for clients
    // using the older contract.
    let refresh_token = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| extract_cookie(c, "refresh_token"))
        .map(str::to_owned)
        .or_else(|| body.and_then(|b| b.0.refresh_token))
        .ok_or(CoreError::Unauthorized)?;

    let secrets = state.token_secrets();
    let claims = ecom_auth::validate_refresh_token(&refresh_token, &secrets.session);

    #[allow(clippy::single_match_else)]
    let (sub, email, _role_from_token) = match claims {
        // Typed refresh token — rotate the family with reuse detection.
        Ok(c) => {
            let fam = c.fam.clone().unwrap_or_default();
            let jti = c.jti.clone().unwrap_or_default();
            match state.auth_sessions().rotate_refresh(&fam, &jti).await? {
                RefreshOutcome::Rotated { .. } => (c.sub, c.email, c.role),
                RefreshOutcome::ReuseDetected => {
                    tracing::warn!("refresh reuse detected — forcing re-login");
                    return Err(CoreError::Unauthorized);
                }
                RefreshOutcome::Invalid => return Err(CoreError::Unauthorized),
            }
        }
        // Legacy refresh token (dual-validation window): migrate it into a
        // fresh typed session. Acceptable only while legacy cookies exist.
        Err(_) => {
            let allow_legacy = std::env::var("AUTH_STRICT_TOKENS").map_or(true, |v| v != "1");
            if !allow_legacy {
                return Err(CoreError::Unauthorized);
            }
            let legacy = ecom_auth::validate_access_token(&refresh_token, &secrets.session, true)
                .map_err(|_| CoreError::Unauthorized)?;
            // Only accept legacy tokens whose TTL marks them as refresh
            // tokens (exp - iat == 7 days) to avoid minting sessions from
            // stolen legacy access tokens.
            let ttl = legacy.exp - legacy.iat;
            if ttl != ecom_auth::REFRESH_TOKEN_TTL_SECS {
                return Err(CoreError::Unauthorized);
            }
            (legacy.sub, legacy.email, legacy.role)
        }
    };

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

    // Re-fetch role from the store so a demoted user cannot keep refreshing
    // into their old role.
    let user_id: Uuid = sub.parse().map_err(|_| CoreError::Unauthorized)?;
    let user = state
        .user_repo()
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::Unauthorized)?;
    let role = user.role;

    let (auth_headers, access, refresh, csrf_value) = issue_session(
        &state,
        &sub,
        &email,
        &role,
        user.vendor_id,
        user_agent.as_deref(),
        ip.as_deref(),
    )
    .await?;

    let body = AuthResponse {
        user: UserResponse {
            id: sub,
            email,
            role,
            first_name: String::new(),
            last_name: String::new(),
            email_verified_at: None,
            mfa_enabled: None,
        },
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
        mfa_required: None,
    };

    Ok((auth_headers, Json(ApiResponse::ok(body))))
}

pub async fn me(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<UserResponse>>, CoreError> {
    let repo = state.user_repo();
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let user = repo
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::NotFound("User not found".into()))?;
    let (has_totp, _has_passkey) = state.mfa().enrollment_state(user_id).await?;

    Ok(Json(ApiResponse::ok(UserResponse {
        id: user.id.to_string(),
        email: user.email,
        role: user.role,
        first_name: user.first_name,
        last_name: user.last_name,
        email_verified_at: user.email_verified_at.map(|t| t.to_rfc3339()),
        mfa_enabled: Some(has_totp),
    })))
}

#[derive(Debug, Serialize)]
pub struct ProfileResponse {
    pub user: UserResponse,
    pub addresses: Vec<AddressResponse>,
}

#[derive(Debug, Serialize)]
pub struct AddressResponse {
    pub id: String,
    pub label: String,
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub county: Option<String>,
    pub postcode: String,
    pub country: String,
    pub is_default: bool,
}

pub async fn get_profile(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<ProfileResponse>>, CoreError> {
    let repo = state.user_repo();
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let user = repo
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::NotFound("User not found".into()))?;

    let address_repo = state.address_repo();
    let addresses = address_repo.list_by_user(user_id).await?;

    let address_responses: Vec<AddressResponse> = addresses
        .into_iter()
        .map(|a| AddressResponse {
            id: a.id.to_string(),
            label: a.label,
            line1: a.line1,
            line2: a.line2,
            city: a.city,
            county: a.county,
            postcode: a.postcode,
            country: a.country,
            is_default: a.is_default,
        })
        .collect();

    let (has_totp, _has_passkey) = state.mfa().enrollment_state(user_id).await?;
    let mut user_resp = user_response(&user);
    user_resp.mfa_enabled = Some(has_totp);

    Ok(Json(ApiResponse::ok(ProfileResponse {
        user: user_resp,
        addresses: address_responses,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub first_name: String,
    pub last_name: String,
}

pub async fn update_profile(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<UpdateProfileRequest>,
) -> Result<Json<ApiResponse<UserResponse>>, CoreError> {
    let repo = state.user_repo();
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;

    let user = repo
        .update_profile(user_id, &body.first_name, &body.last_name)
        .await?;

    Ok(Json(ApiResponse::ok(user_response(&user))))
}

#[derive(Debug, Deserialize)]
pub struct CreateAddressRequest {
    pub label: String,
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub county: Option<String>,
    pub postcode: String,
    pub country: String,
    pub is_default: bool,
}

pub async fn create_address(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreateAddressRequest>,
) -> Result<Json<ApiResponse<AddressResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.address_repo();

    if body.is_default {
        repo.clear_defaults(user_id).await?;
    }

    let id: Uuid = repo
        .create(
            user_id,
            &body.label,
            &body.line1,
            body.line2.as_deref(),
            &body.city,
            body.county.as_deref(),
            &body.postcode,
            &body.country,
            body.is_default,
        )
        .await?;

    Ok(Json(ApiResponse::ok(AddressResponse {
        id: id.to_string(),
        label: body.label,
        line1: body.line1,
        line2: body.line2,
        city: body.city,
        county: body.county,
        postcode: body.postcode,
        country: body.country,
        is_default: body.is_default,
    })))
}

pub async fn delete_address(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(address_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.address_repo();

    let deleted = repo.delete(address_id, user_id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Address not found".into()));
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Address deleted"
    }))))
}

#[derive(Debug, Deserialize)]
pub struct UpdateAddressRequest {
    pub label: String,
    pub line1: String,
    pub line2: Option<String>,
    pub city: String,
    pub county: Option<String>,
    pub postcode: String,
    pub country: String,
    pub is_default: bool,
}

pub async fn update_address(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(address_id): Path<Uuid>,
    Json(body): Json<UpdateAddressRequest>,
) -> Result<Json<ApiResponse<AddressResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.address_repo();

    if body.is_default {
        repo.clear_defaults(user_id).await?;
    }

    let updated = repo
        .update(
            address_id,
            user_id,
            &body.label,
            &body.line1,
            body.line2.as_deref(),
            &body.city,
            body.county.as_deref(),
            &body.postcode,
            &body.country,
            body.is_default,
        )
        .await?;
    if !updated {
        return Err(CoreError::NotFound("Address not found".into()));
    }

    Ok(Json(ApiResponse::ok(AddressResponse {
        id: address_id.to_string(),
        label: body.label,
        line1: body.line1,
        line2: body.line2,
        city: body.city,
        county: body.county,
        postcode: body.postcode,
        country: body.country,
        is_default: body.is_default,
    })))
}

pub async fn logout(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<(HeaderMap, Json<ApiResponse<LogoutResponse>>), CoreError> {
    tracing::info!(user_id = %auth.user_id, "User logged out");

    // Server-side revocation for typed sessions (logout is no longer just a
    // cookie clear). Legacy tokens have no session to revoke.
    if let Some(sid) = auth.session_id.clone() {
        state.auth_sessions().revoke_session(&sid).await?;
    }

    let mut headers = HeaderMap::new();

    let clear_access = "access_token=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0";
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(clear_access)
            .map_err(|_| CoreError::BadRequest("Invalid cookie value".into()))?,
    );

    let clear_refresh = "refresh_token=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0";
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(clear_refresh)
            .map_err(|_| CoreError::BadRequest("Invalid cookie value".into()))?,
    );

    let clear_csrf = "csrf_token=; Path=/; Secure; SameSite=Strict; Max-Age=0";
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(clear_csrf)
            .map_err(|_| CoreError::BadRequest("Invalid cookie value".into()))?,
    );

    Ok((
        headers,
        Json(ApiResponse::ok(LogoutResponse {
            message: "Logged out successfully".to_string(),
        })),
    ))
}

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<ChangePasswordRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;

    validate_password_policy(&body.new_password)?;

    let repo = state.user_repo();
    let user = repo
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::NotFound("User not found".into()))?;

    if !ecom_auth::verify_password(&body.current_password, &user.password_hash)? {
        return Err(CoreError::Unauthorized);
    }

    let new_hash = ecom_auth::hash_password(&body.new_password)?;
    repo.update_password(user_id, &new_hash).await?;

    // Invalidate every session — a password change must evict all devices.
    state
        .auth_sessions()
        .revoke_all_for_user(&user_id.to_string())
        .await?;
    tracing::info!(user_id = %user_id, "Password changed; all sessions revoked");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Password changed successfully"
    }))))
}

#[derive(Debug, Deserialize)]
pub struct ForgotPasswordRequest {
    pub email: String,
}

/// `POST /api/v1/auth/forgot-password`
///
/// Generates a JWT reset token (15 min TTL) and emails it as a reset link.
/// Always returns a generic success response so the endpoint does not reveal
/// whether the email address exists. If email is not configured, the token is
/// returned in the response body (development mode).
pub async fn forgot_password(
    State(state): State<AppState>,
    Json(body): Json<ForgotPasswordRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.user_repo();
    let email = normalize_email(&body.email);
    if let Some(user) = repo.find_by_email(&email).await? {
        let token = ecom_auth::generate_password_reset_token(
            &user.id.to_string(),
            &state.token_secrets().reset,
        )?;
        let base_url = state.config().public_base_url.clone();
        let reset_link = format!("{base_url}/account/reset-password?token={token}");

        if let Some(sender) = state.email_sender() {
            let html = format!(
                "<html><body>\
                 <h2>Password Reset</h2>\
                 <p>Click the link below to reset your password:</p>\
                 <p><a href=\"{reset_link}\">{reset_link}</a></p>\
                 <p>This link expires in 15 minutes. \
                 If you did not request this, you can ignore this email.</p>\
                 </body></html>"
            );
            if let Err(e) = sender.send(&user.email, "Password Reset", &html).await {
                tracing::warn!(error = %e, "Failed to enqueue password reset email");
            }
        } else if std::env::var("AUTH_DEV_RESET_TOKENS").ok().as_deref() == Some("1") {
            // Explicit opt-in dev mode only. The historic unconditional
            // return meant a Resend outage in production handed out valid
            // password-reset tokens for ANY email address — account takeover.
            return Ok(Json(ApiResponse::ok(serde_json::json!({
                "message": "Email not configured — returning reset token (dev mode)",
                "reset_token": token,
                "reset_link": reset_link,
            }))));
        } else {
            tracing::error!(
                "Password-reset email could not be sent: no email sender configured \
                 (and AUTH_DEV_RESET_TOKENS is not enabled) — reset token NOT disclosed"
            );
        }
    }

    // Generic response — never reveal whether the email exists.
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "If that email exists, a reset link has been sent"
    }))))
}

#[derive(Debug, Deserialize)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

/// `POST /api/v1/auth/reset-password`
///
/// Validates the JWT reset token and sets the new password.
pub async fn reset_password(
    State(state): State<AppState>,
    Json(body): Json<ResetPasswordRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    validate_password_policy(&body.new_password)?;

    let claims =
        ecom_auth::validate_password_reset_token(&body.token, &state.token_secrets().reset)?;
    let user_id: Uuid = claims
        .sub
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid reset token".into()))?;

    let new_hash = ecom_auth::hash_password(&body.new_password)?;
    let repo = state.user_repo();
    repo.update_password(user_id, &new_hash).await?;

    // A reset evicts every existing session (including the requester's).
    state
        .auth_sessions()
        .revoke_all_for_user(&user_id.to_string())
        .await?;
    tracing::info!(user_id = %user_id, "Password reset via email token; all sessions revoked");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Password reset successfully"
    }))))
}

#[derive(Debug, Serialize)]
pub struct LogoutResponse {
    pub message: String,
}

// ═════════════════════════════════════════════════════════════════════
// Session management (device listing + revocation)
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Serialize)]
pub struct SessionResponse {
    pub id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
    pub current: bool,
}

/// `GET /auth/sessions` — list the caller's live sessions.
pub async fn list_sessions(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<Vec<SessionResponse>>>, CoreError> {
    let sessions = state.auth_sessions().list_sessions(&auth.user_id).await?;
    let resp = sessions
        .into_iter()
        .map(|s| SessionResponse {
            id: s.id.clone(),
            created_at: s.created_at,
            expires_at: s.expires_at,
            user_agent: s.user_agent,
            ip: s.ip,
            current: Some(s.id) == auth.session_id,
        })
        .collect();
    Ok(Json(ApiResponse::ok(resp)))
}

/// `DELETE /auth/sessions/{id}` — revoke one of the caller's sessions.
pub async fn revoke_session(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(session_id): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    // Ownership check: only sessions belonging to the caller can be revoked.
    let sessions = state.auth_sessions().list_sessions(&auth.user_id).await?;
    if !sessions.iter().any(|s| s.id == session_id) {
        return Err(CoreError::NotFound("Session not found".into()));
    }
    state.auth_sessions().revoke_session(&session_id).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Session revoked"
    }))))
}

/// `POST /auth/sessions/revoke-all` — logout everywhere.
pub async fn revoke_all_sessions(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let n = state
        .auth_sessions()
        .revoke_all_for_user(&auth.user_id)
        .await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": format!("Revoked {n} session(s)")
    }))))
}

// ═════════════════════════════════════════════════════════════════════
// MFA — TOTP enrollment, challenge verification, recovery codes
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Serialize)]
pub struct TotpEnrollResponse {
    /// otpauth:// URL for QR display.
    pub otpauth_url: String,
    /// Enrollment id to present at /auth/mfa/totp/confirm.
    pub enrollment_id: String,
}

/// `POST /auth/mfa/totp/enroll` — begin TOTP enrollment (authenticated).
/// The secret is stored unconfirmed and cannot be used until confirmed.
/// Resolve `(user_id, email)` from either an authenticated session or a
/// valid pre-MFA pending token. Staff MUST enroll TOTP before they can
/// hold a session (chicken-and-egg), so enrollment endpoints accept the
/// pending token — which is only minted after successful password
/// verification — as proof of identity.
fn resolve_enrollment_identity(
    state: &AppState,
    maybe: Option<AuthUser>,
    pending_token: Option<&str>,
) -> Result<(Uuid, String), CoreError> {
    if let Some(auth) = maybe {
        let uid: Uuid = auth
            .user_id
            .parse()
            .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
        return Ok((uid, auth.email));
    }
    let token = pending_token.ok_or(CoreError::Unauthorized)?;
    let claims = ecom_auth::validate_mfa_pending_token(token, &state.token_secrets().session)?;
    let uid: Uuid = claims.sub.parse().map_err(|_| CoreError::Unauthorized)?;
    Ok((uid, claims.email))
}

#[derive(Debug, Default, Deserialize)]
pub struct EnrollmentAuth {
    /// Pending-login token (staff first-login bootstrap).
    pub pending_token: Option<String>,
}

pub async fn totp_enroll(
    State(state): State<AppState>,
    MaybeUser(maybe): MaybeUser,
    body: Option<Json<EnrollmentAuth>>,
) -> Result<Json<ApiResponse<TotpEnrollResponse>>, CoreError> {
    let pending = body.and_then(|b| b.0.pending_token);
    let (user_id, email) = resolve_enrollment_identity(&state, maybe, pending.as_deref())?;
    let enrollment = ecom_auth::generate_totp_enrollment(&email, &state.brand_config().brand.name)?;
    let factor_id = state
        .mfa()
        .add_factor(user_id, "totp", &enrollment.secret_base32, None)
        .await?;
    Ok(Json(ApiResponse::ok(TotpEnrollResponse {
        otpauth_url: enrollment.otpauth_url,
        enrollment_id: factor_id.to_string(),
    })))
}

#[derive(Debug, Deserialize)]
pub struct TotpConfirmRequest {
    pub enrollment_id: String,
    pub code: String,
    /// Pending-login token (staff first-login bootstrap).
    pub pending_token: Option<String>,
}

/// `POST /auth/mfa/totp/confirm` — confirm enrollment with a valid code;
/// generates recovery codes (returned exactly once).
pub async fn totp_confirm(
    State(state): State<AppState>,
    MaybeUser(maybe): MaybeUser,
    Json(body): Json<TotpConfirmRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let (user_id, email) =
        resolve_enrollment_identity(&state, maybe, body.pending_token.as_deref())?;
    let factor_id: Uuid = body
        .enrollment_id
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid enrollment id".into()))?;

    let pending = state
        .mfa()
        .pending_factor(user_id, "totp")
        .await?
        .ok_or(CoreError::NotFound("No pending enrollment".into()))?;
    if pending.id != factor_id {
        return Err(CoreError::BadRequest("Enrollment mismatch".into()));
    }
    if !ecom_auth::verify_totp(
        &pending.payload,
        &email,
        &state.brand_config().brand.name,
        &body.code,
    )? {
        return Err(CoreError::BadRequest("Invalid code".into()));
    }
    state.mfa().confirm_factor(factor_id).await?;

    // Recovery codes (plaintext shown once; only hashes stored).
    let codes = ecom_auth::generate_recovery_codes(8);
    for code in &codes {
        state
            .mfa()
            .add_factor(
                user_id,
                "recovery",
                &ecom_auth::hash_recovery_code(code),
                None,
            )
            .await?;
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "TOTP enabled",
        "recovery_codes": codes
    }))))
}

#[derive(Debug, Deserialize)]
pub struct MfaVerifyRequest {
    pub pending_token: String,
    pub code: String,
}

/// `POST /auth/mfa/verify` — complete a pending login with a TOTP or
/// recovery code; issues the real session on success.
pub async fn mfa_verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<MfaVerifyRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let secrets = state.token_secrets();
    let pending = ecom_auth::validate_mfa_pending_token(&body.pending_token, &secrets.session)?;
    let user_id: Uuid = pending.sub.parse().map_err(|_| CoreError::Unauthorized)?;

    // Try TOTP factors, then recovery codes (single use).
    let mut authenticated = false;
    for factor in state.mfa().confirmed_factors(user_id, &["totp"]).await? {
        if ecom_auth::verify_totp(
            &factor.payload,
            &pending.email,
            &state.brand_config().brand.name,
            &body.code,
        )? {
            state.mfa().touch_used(factor.id).await?;
            authenticated = true;
            break;
        }
    }
    if !authenticated {
        for factor in state
            .mfa()
            .confirmed_factors(user_id, &["recovery"])
            .await?
        {
            if factor.payload == ecom_auth::hash_recovery_code(&body.code) {
                // Recovery codes are single-use.
                state.mfa().delete_factor(factor.id, user_id).await?;
                authenticated = true;
                break;
            }
        }
    }
    if !authenticated {
        state.login_attempts().record_failure(user_id).await?;
        return Err(CoreError::Unauthorized);
    }

    state.login_attempts().record_success(user_id).await?;
    state.user_repo().update_last_login(user_id).await?;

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

    let mfa_user = state
        .user_repo()
        .find_by_id(pending.sub.parse().map_err(|_| CoreError::Unauthorized)?)
        .await?
        .ok_or(CoreError::Unauthorized)?;
    let (auth_headers, access, refresh, csrf_value) = issue_session(
        &state,
        &pending.sub,
        &pending.email,
        &pending.role,
        mfa_user.vendor_id,
        user_agent.as_deref(),
        ip.as_deref(),
    )
    .await?;

    Ok((
        auth_headers,
        Json(ApiResponse::ok(AuthResponse {
            user: UserResponse {
                id: pending.sub,
                email: pending.email,
                role: pending.role,
                first_name: String::new(),
                last_name: String::new(),
                email_verified_at: None,
                mfa_enabled: None,
            },
            access_token: Some(access),
            refresh_token: Some(refresh),
            csrf_token: Some(csrf_value),
            mfa_required: None,
        })),
    ))
}

// ═════════════════════════════════════════════════════════════════════
// Email verification
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct VerifyEmailTokenRequest {
    pub token: String,
}

/// `POST /auth/verify-email` — confirm an email with a verification token.
pub async fn verify_email(
    State(state): State<AppState>,
    Json(body): Json<VerifyEmailTokenRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let claims = ecom_auth::validate_email_verification_token(
        &body.token,
        &state.token_secrets().verification,
    )?;
    let user_id: Uuid = claims
        .sub
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid verification token".into()))?;
    state.email_verification().mark_verified(user_id).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Email verified"
    }))))
}

/// `POST /auth/verify-email/resend` — re-send the verification email.
pub async fn resend_verification(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    if state.email_verification().is_verified(user_id).await? {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "Email already verified"
        }))));
    }
    let token = ecom_auth::generate_email_verification_token(
        &auth.user_id,
        &state.token_secrets().verification,
    )?;
    let base_url = state.config().public_base_url.clone();
    let link = format!("{base_url}/account/verify-email?token={token}");
    if let Some(sender) = state.email_sender() {
        let html = format!(
            "<html><body><h2>Verify your email</h2><p><a href='{link}'>{link}</a></p><p>This link expires in 24 hours.</p></body></html>"
        );
        if let Err(e) = sender.send(&auth.email, "Verify your email", &html).await {
            tracing::warn!(error = %e, "failed to send verification email");
        }
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Verification email sent"
    }))))
}

// ═════════════════════════════════════════════════════════════════════
// Step-up ("sudo mode") for sensitive staff operations
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct StepUpRequest {
    /// Password confirmation, or a TOTP code when the caller prefers.
    pub password: Option<String>,
    pub totp_code: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StepUpResponse {
    /// Elevation token to present as `X-Step-Up-Token` on sensitive calls.
    pub step_up_token: String,
    pub expires_in_secs: i64,
}

/// `POST /auth/step-up` — prove recent identity; returns a 5-minute
/// elevation token accepted by sensitive staff endpoints.
pub async fn step_up(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<StepUpRequest>,
) -> Result<Json<ApiResponse<StepUpResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;

    // Password confirmation, or TOTP for accounts without one configured.
    if let Some(password) = body.password.as_deref() {
        let user = state
            .user_repo()
            .find_by_id(user_id)
            .await?
            .ok_or(CoreError::Unauthorized)?;
        if !ecom_auth::verify_password(password, &user.password_hash)? {
            return Err(CoreError::Unauthorized);
        }
    } else if let Some(code) = body.totp_code.as_deref() {
        let factors = state.mfa().confirmed_factors(user_id, &["totp"]).await?;
        let ok = factors.iter().any(|f| {
            ecom_auth::verify_totp(
                &f.payload,
                &auth.email,
                &state.brand_config().brand.name,
                code,
            )
            .unwrap_or(false)
        });
        if !ok {
            return Err(CoreError::Unauthorized);
        }
    } else {
        return Err(CoreError::BadRequest(
            "Provide password or totp_code".into(),
        ));
    }

    let token = ecom_auth::generate_step_up_token(&auth.user_id, &state.token_secrets().step_up)?;
    Ok(Json(ApiResponse::ok(StepUpResponse {
        step_up_token: token,
        expires_in_secs: ecom_auth::STEP_UP_TTL_SECS,
    })))
}

/// Validate an `X-Step-Up-Token` header for an operation.
pub fn check_step_up(
    state: &AppState,
    auth: &AuthUser,
    headers: &HeaderMap,
    operation: &str,
) -> Result<(), CoreError> {
    let policy = policy_for(auth.role);
    if !ecom_auth::requires_step_up(policy, operation) {
        return Ok(());
    }
    let token = headers
        .get("x-step-up-token")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            CoreError::Forbidden(format!(
                "This operation requires recent authentication — call /auth/step-up ({operation})"
            ))
        })?;
    let claims = ecom_auth::validate_step_up_token(token, &state.token_secrets().step_up)?;
    if claims.sub != auth.user_id {
        return Err(CoreError::Forbidden("Step-up token mismatch".into()));
    }
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════
// WebAuthn passkeys
// ═════════════════════════════════════════════════════════════════════

/// Build the `WebAuthn` relying party from env: `WEBAUTHN_RP_ID`
/// (default: the host of `PUBLIC_BASE_URL`) and `WEBAUTHN_ORIGIN`
/// (default: `PUBLIC_BASE_URL`).
fn webauthn_rp(state: &AppState) -> Result<ecom_auth::webauthn::Webauthn, CoreError> {
    let base = state.config().public_base_url.clone();
    let origin = std::env::var("WEBAUTHN_ORIGIN").unwrap_or_else(|_| base.clone());
    let rp_id = std::env::var("WEBAUTHN_RP_ID").unwrap_or_else(|_| {
        url::Url::parse(&base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "localhost".to_string())
    });
    ecom_auth::build_webauthn(&rp_id, &origin)
}

#[derive(Debug, Serialize)]
pub struct WebauthnOptionsResponse {
    /// JSON to hand directly to `navigator.credentials.create()` /
    /// `navigator.credentials.get()`.
    pub options: serde_json::Value,
    /// Challenge handle to present at the finish endpoint.
    pub challenge_id: String,
}

#[derive(Debug, Deserialize)]
pub struct WebauthnFinishRequest {
    pub challenge_id: String,
    /// The `navigator.credentials` result serialized to JSON.
    pub credential: serde_json::Value,
}

/// `POST /auth/webauthn/register/options` — begin passkey enrollment.
pub async fn webauthn_register_options(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<WebauthnOptionsResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let wa = webauthn_rp(&state)?;
    let (options, challenge) = ecom_auth::start_registration(&wa, &auth.user_id, &auth.email)?;
    let payload = serde_json::to_string(&challenge).map_err(|e| CoreError::Internal(e.into()))?;
    let challenge_id = state
        .mfa()
        .add_factor(
            user_id,
            "webauthn_challenge",
            &payload,
            Some(chrono::Utc::now() + chrono::Duration::seconds(ecom_auth::CHALLENGE_TTL_SECS)),
        )
        .await?
        .to_string();
    Ok(Json(ApiResponse::ok(WebauthnOptionsResponse {
        options,
        challenge_id,
    })))
}

/// `POST /auth/webauthn/register` — complete passkey enrollment.
pub async fn webauthn_register_finish(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<WebauthnFinishRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let challenge_id: Uuid = body
        .challenge_id
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid challenge id".into()))?;

    // Fetch + consume the challenge (single use).
    let challenge = state
        .mfa()
        .pending_factor(user_id, "webauthn_challenge")
        .await?
        .ok_or(CoreError::BadRequest("Challenge expired".into()))?;
    if challenge.id != challenge_id
        || challenge
            .grace_deadline
            .is_some_and(|d| d < chrono::Utc::now())
    {
        return Err(CoreError::BadRequest("Challenge expired".into()));
    }
    state.mfa().delete_factor(challenge_id, user_id).await?;

    let envelope: ecom_auth::WebauthnChallenge = serde_json::from_str(&challenge.payload)
        .map_err(|_| CoreError::BadRequest("Invalid challenge payload".into()))?;
    let ecom_auth::WebauthnChallenge::Registration {
        state: state_json, ..
    } = envelope
    else {
        return Err(CoreError::BadRequest("Wrong challenge kind".into()));
    };

    let wa = webauthn_rp(&state)?;
    let passkey = ecom_auth::finish_registration(&wa, &state_json, &body.credential)?;
    let stored = ecom_auth::encode_passkey(&passkey)?;
    let grace = policy_for(auth.role)
        .passkey_grace_days
        .map(|d| chrono::Utc::now() + chrono::Duration::days(d));
    state
        .mfa()
        .add_factor(user_id, "webauthn", &stored, grace)
        .await?
        .to_string();
    // Immediately confirmed — the ceremony IS the proof of possession.
    let pid = state.mfa().pending_factor(user_id, "webauthn").await?;
    if let Some(p) = pid {
        state.mfa().confirm_factor(p.id).await?;
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Passkey enrolled"
    }))))
}

/// `POST /auth/webauthn/auth/options` — begin passkey authentication.
pub async fn webauthn_auth_options(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<WebauthnOptionsResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let factors = state
        .mfa()
        .confirmed_factors(user_id, &["webauthn"])
        .await?;
    let keys: Vec<_> = factors
        .iter()
        .filter_map(|f| ecom_auth::decode_passkey(&f.payload).ok())
        .collect();
    if keys.is_empty() {
        return Err(CoreError::BadRequest("No passkey enrolled".into()));
    }
    let wa = webauthn_rp(&state)?;
    let (options, challenge) = ecom_auth::start_authentication(&wa, &keys)?;
    let payload = serde_json::to_string(&challenge).map_err(|e| CoreError::Internal(e.into()))?;
    let challenge_id = state
        .mfa()
        .add_factor(
            user_id,
            "webauthn_challenge",
            &payload,
            Some(chrono::Utc::now() + chrono::Duration::seconds(ecom_auth::CHALLENGE_TTL_SECS)),
        )
        .await?
        .to_string();
    Ok(Json(ApiResponse::ok(WebauthnOptionsResponse {
        options,
        challenge_id,
    })))
}

/// `POST /auth/webauthn/auth` — complete passkey authentication.
pub async fn webauthn_auth_finish(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<WebauthnFinishRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let challenge_id: Uuid = body
        .challenge_id
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid challenge id".into()))?;
    let challenge = state
        .mfa()
        .pending_factor(user_id, "webauthn_challenge")
        .await?
        .ok_or(CoreError::BadRequest("Challenge expired".into()))?;
    if challenge.id != challenge_id {
        return Err(CoreError::BadRequest("Challenge expired".into()));
    }
    state.mfa().delete_factor(challenge_id, user_id).await?;
    let envelope: ecom_auth::WebauthnChallenge = serde_json::from_str(&challenge.payload)
        .map_err(|_| CoreError::BadRequest("Invalid challenge payload".into()))?;
    let ecom_auth::WebauthnChallenge::Authentication {
        state: state_json, ..
    } = envelope
    else {
        return Err(CoreError::BadRequest("Wrong challenge kind".into()));
    };
    let wa = webauthn_rp(&state)?;
    ecom_auth::finish_authentication(&wa, &state_json, &body.credential)?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Passkey verified"
    }))))
}

// ═════════════════════════════════════════════════════════════════════
// Email change (dual-confirm)
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Deserialize)]
pub struct EmailChangeRequest {
    pub new_email: String,
    pub current_password: String,
}

/// `POST /auth/email-change/request` — password-confirmed request; sends a
/// confirmation link to the NEW address and a security notice to the OLD
/// one. Generic responses avoid leaking account state.
pub async fn email_change_request(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<EmailChangeRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let new_email = normalize_email(&body.new_email);
    if new_email.is_empty() || !new_email.contains('@') {
        return Err(CoreError::BadRequest("Invalid email address".into()));
    }
    if new_email.eq_ignore_ascii_case(&auth.email) {
        return Err(CoreError::BadRequest(
            "New email must differ from the current email".into(),
        ));
    }

    let user = state
        .user_repo()
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::Unauthorized)?;
    if !ecom_auth::verify_password(&body.current_password, &user.password_hash)? {
        return Err(CoreError::Unauthorized);
    }
    if state.user_repo().find_by_email(&new_email).await?.is_some() {
        // Do not reveal whether the address is taken — generic success.
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "message": "If the address is available, a confirmation link has been sent"
        }))));
    }

    let token = ecom_auth::generate_email_change_token(
        &user.id.to_string(),
        &new_email,
        &state.token_secrets().verification,
    )?;
    let mut h = sha2::Sha256::new();
    h.update(token.as_bytes());
    let token_hash = hex::encode(h.finalize());
    state
        .email_changes()
        .create(user.id, &user.email, &new_email, &token_hash)
        .await?;

    let base_url = state.config().public_base_url.clone();
    let link = format!("{base_url}/account/email-change?token={token}");
    if let Some(sender) = state.email_sender() {
        // To the NEW address: actionable confirmation (24h expiry).
        let html = format!(
            "<html><body><h2>Confirm your new email address</h2>\
             <p>You requested changing your {} account email to this address.</p>\
             <p><a href='{link}'>Confirm the change</a></p>\
             <p>This link expires in 24 hours and can be used once.</p></body></html>",
            state.brand_config().brand.name
        );
        if let Err(e) = sender
            .send(&new_email, "Confirm your email change", &html)
            .await
        {
            tracing::warn!(error = %e, "failed to send email-change confirmation");
        }
        // To the OLD address: security notice, no action link.
        let notice = format!(
            "<html><body><h2>Email change requested</h2>\
             <p>A request was made to change your account email to {new_email}.</p>\
             <p>If this was not you, change your password immediately.</p></body></html>"
        );
        if let Err(e) = sender
            .send(
                &user.email,
                "Security notice: email change requested",
                &notice,
            )
            .await
        {
            tracing::warn!(error = %e, "failed to send email-change notice");
        }
    }
    tracing::info!(user_id = %user.id, "email change requested");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "If the address is available, a confirmation link has been sent"
    }))))
}

#[derive(Debug, Deserialize)]
pub struct EmailChangeConfirmRequest {
    pub token: String,
}

/// `POST /auth/email-change/confirm` — consume the single-use token, set
/// the new email (unverified), revoke every OTHER session.
pub async fn email_change_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Json<EmailChangeConfirmRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use ecom_auth::SessionStore as _;

    let claims =
        ecom_auth::validate_email_change_token(&body.token, &state.token_secrets().verification)?;
    let mut h = sha2::Sha256::new();
    h.update(body.token.as_bytes());
    let token_hash = hex::encode(h.finalize());

    let row = state
        .email_changes()
        .consume(&token_hash)
        .await?
        .ok_or(CoreError::BadRequest(
            "Invalid or expired confirmation link".into(),
        ))?;

    // Token sub must match the recorded user (defense in depth).
    if row.user_id.to_string() != claims.sub || row.new_email != claims.new_email {
        return Err(CoreError::BadRequest("Invalid confirmation link".into()));
    }

    state
        .user_repo()
        .update_email(row.user_id, &row.new_email)
        .await?;

    // Revoke every session; the actor may keep the current one when it is
    // identifiable via cookie (same-user session header absent otherwise).
    state
        .auth_sessions()
        .revoke_all_for_user(&row.user_id.to_string())
        .await?;
    let _ = &headers;
    tracing::info!(user_id = %row.user_id, "email changed; sessions revoked");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Email updated. Please sign in again."
    }))))
}

// ═════════════════════════════════════════════════════════════════════
// Referral code (customer view)
// ═════════════════════════════════════════════════════════════════════

#[derive(Debug, Serialize)]
pub struct ReferralCodeResponse {
    /// The opaque `r1_…` share code.
    pub code: String,
    /// Ready-to-share link.
    pub share_url: String,
    /// Discount the referred friend receives (percent).
    pub discount_percent: u8,
}

/// `GET /account/referral` — the caller's own referral code (mints on
/// first view; no validity recharge — permanent codes only).
pub async fn referral_code(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<ReferralCodeResponse>>, CoreError> {
    let issued = ecom_db::referral::ensure_referral_code(
        state.pool(),
        &auth.email,
        &state.config().referral_encryption_key,
        state.config().referral_discount_percent,
        None,
    )
    .await
    .map_err(CoreError::Internal)?;

    let Some(issued) = issued else {
        // Feature disabled (no encryption key configured).
        return Err(CoreError::NotFound(
            "Referral program is not available".into(),
        ));
    };

    let share_url = format!(
        "{}/?ref={}",
        state.config().public_base_url.trim_end_matches('/'),
        issued.code
    );
    Ok(Json(ApiResponse::ok(ReferralCodeResponse {
        code: issued.code,
        share_url,
        discount_percent: state.config().referral_discount_percent,
    })))
}

#[derive(Debug, Deserialize)]
pub struct TotpDisableRequest {
    pub code: String,
}

/// `POST /auth/mfa/totp/disable` — remove all MFA factors after verifying a
/// live TOTP or recovery code (proves the caller still controls a factor).
pub async fn totp_disable(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<TotpDisableRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;

    // Verify against TOTP first, then recovery codes.
    let mut verified = false;
    for factor in state.mfa().confirmed_factors(user_id, &["totp"]).await? {
        if ecom_auth::verify_totp(
            &factor.payload,
            &auth.email,
            &state.brand_config().brand.name,
            &body.code,
        )? {
            verified = true;
            break;
        }
    }
    if !verified {
        for factor in state
            .mfa()
            .confirmed_factors(user_id, &["recovery"])
            .await?
        {
            if factor.payload == ecom_auth::hash_recovery_code(&body.code) {
                state.mfa().delete_factor(factor.id, user_id).await?;
                verified = true;
                break;
            }
        }
    }
    if !verified {
        return Err(CoreError::Unauthorized);
    }

    // Remove every factor of the account (TOTP + remaining recovery + passkeys).
    for kind in ["totp", "recovery", "webauthn"] {
        for factor in state.mfa().confirmed_factors(user_id, &[kind]).await? {
            state.mfa().delete_factor(factor.id, user_id).await?;
        }
    }
    tracing::info!(user_id = %user_id, "MFA disabled");
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Two-factor authentication disabled"
    }))))
}

/// Extract the `kp_visitor_id` cookie from request headers for identity stitching.
fn visitor_id_from_headers(headers: &axum::http::HeaderMap) -> Option<String> {
    let cookie = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())?;
    cookie
        .split(';')
        .find_map(|c| c.trim().strip_prefix("kp_visitor_id="))
        .map(str::to_string)
}

// ── Rider self-registration (marketplace couriers) ──────────────────

/// Rider signup payload. Creates a `rider`-role account plus a rider
/// profile in the `pending` state; an admin must approve before the
/// account can claim delivery work.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct RegisterRiderRequest {
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: String,
    #[serde(default)]
    pub vehicle_type: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/register/rider",
    tag = "auth",
    request_body = RegisterRiderRequest,
    responses(
        (status = 200, description = "Rider account created (pending approval)",
         body = ecom_core::ApiResponse<UserResponse>),
        (status = 409, description = "Email already registered"),
    )
)]
pub async fn register_rider(
    State(state): State<AppState>,
    Json(body): Json<RegisterRiderRequest>,
) -> Result<Json<ApiResponse<UserResponse>>, CoreError> {
    let repo = state.user_repo();

    let email = normalize_email(&body.email);
    if email.is_empty() || body.password.is_empty() || body.phone.trim().is_empty() {
        return Err(CoreError::Validation(
            "Email, password, and phone are required".into(),
        ));
    }
    validate_password_policy(&body.password)?;
    let password_hash = ecom_auth::hash_password(&body.password)?;

    let user = repo
        .create(
            &email,
            &password_hash,
            "rider",
            body.first_name.trim(),
            body.last_name.trim(),
        )
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                CoreError::Conflict("Email already registered".into())
            }
            _ => CoreError::Internal(e.into()),
        })?;

    let profile = ecom_db::repositories::rider_repo::RiderProfileRepo::new(state.pool().clone())
        .upsert(
            user.id,
            &format!("{} {}", body.first_name.trim(), body.last_name.trim()),
            Some(body.phone.trim()),
            body.vehicle_type.as_deref(),
            None,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    tracing::info!(user_id = %user.id, rider_id = %profile.id, "rider self-registration (pending approval)");

    Ok(Json(ApiResponse::ok(user_response(&user))))
}
