use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::header::{HeaderMap, HeaderValue, SET_COOKIE};
use ecom_core::ApiResponse;
use ecom_core::CoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{
    AuthUser, Claims, extract_cookie, generate_access_token, generate_password_reset_token,
    generate_refresh_token, validate_password_reset_token, validate_token,
};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct AuthResponse {
    pub user: UserResponse,
    /// Bearer token for Authorization header auth (cross-origin SPA).
    pub access_token: Option<String>,
    /// Refresh token for token renewal.
    pub refresh_token: Option<String>,
    /// CSRF token for double-submit (cookie-based auth in dev).
    pub csrf_token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UserResponse {
    pub id: String,
    pub email: String,
    pub role: String,
    pub first_name: String,
    pub last_name: String,
}

fn random_token() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    std::iter::repeat_with(|| format!("{:02x}", rng.random::<u8>()))
        .take(32)
        .collect()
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

pub async fn login(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let repo = state.user_repo();
    let email = normalize_email(&body.email);
    let user = repo
        .find_by_email(&email)
        .await?
        .ok_or(CoreError::Unauthorized)?;

    let parsed_hash = PasswordHash::new(&user.password_hash)
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid password hash")))?;
    Argon2::default()
        .verify_password(body.password.as_bytes(), &parsed_hash)
        .map_err(|_| CoreError::Unauthorized)?;

    let claims = Claims {
        sub: user.id.to_string(),
        email: user.email.clone(),
        role: user.role.clone(),
        exp: 0,
        iat: 0,
    };

    let access = generate_access_token(&claims, &state.config().jwt_secret)?;
    let refresh = generate_refresh_token(&claims, &state.config().jwt_secret)?;
    let csrf_value = random_token();

    repo.update_last_login(user.id).await?;

    let headers = build_auth_headers(&access, &refresh, &csrf_value)?;

    let body = AuthResponse {
        user: UserResponse {
            id: user.id.to_string(),
            email: user.email,
            role: user.role,
            first_name: user.first_name,
            last_name: user.last_name,
        },
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
    };

    Ok((headers, Json(ApiResponse::ok(body))))
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
}

pub async fn register(
    State(state): State<AppState>,
    Json(body): Json<RegisterRequest>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    let repo = state.user_repo();

    let email = normalize_email(&body.email);
    if email.is_empty() || body.password.is_empty() {
        return Err(CoreError::Validation(
            "Email and password are required".into(),
        ));
    }
    if body.password.len() < 8
        || !body.password.chars().any(char::is_uppercase)
        || !body.password.chars().any(char::is_lowercase)
        || !body.password.chars().any(|c| c.is_ascii_digit())
    {
        return Err(CoreError::Validation(
            "Password must be at least 8 characters with uppercase, lowercase, and a digit".into(),
        ));
    }

    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let password_hash = Argon2::default()
        .hash_password(body.password.as_bytes(), &salt)
        .map_err(|e: argon2::password_hash::Error| CoreError::Internal(e.into()))?
        .to_string();

    // Names are optional on the frontend; trim and default to empty strings.
    let first = body.first_name.trim().to_string();
    let last = body.last_name.trim().to_string();

    let user = repo
        .create(&email, &password_hash, "viewer", &first, &last)
        .await?;

    let claims = Claims {
        sub: user.id.to_string(),
        email: user.email.clone(),
        role: user.role.clone(),
        exp: 0,
        iat: 0,
    };

    let access = generate_access_token(&claims, &state.config().jwt_secret)?;
    let refresh = generate_refresh_token(&claims, &state.config().jwt_secret)?;
    let csrf_value = random_token();

    repo.update_last_login(user.id).await?;

    let headers = build_auth_headers(&access, &refresh, &csrf_value)?;

    let resp = AuthResponse {
        user: UserResponse {
            id: user.id.to_string(),
            email: user.email,
            role: user.role,
            first_name: user.first_name,
            last_name: user.last_name,
        },
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
    };

    Ok((headers, Json(ApiResponse::ok(resp))))
}

#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: Option<String>,
}

pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<RefreshRequest>>,
) -> Result<(HeaderMap, Json<ApiResponse<AuthResponse>>), CoreError> {
    // Cookie-first: the SPA's tokens live in HttpOnly cookies (JS cannot read
    // them to send in the body), so the refresh token comes from the
    // `refresh_token` cookie. The body token remains accepted as a fallback
    // for clients still using the older body-based contract.
    let refresh_token = headers
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| extract_cookie(c, "refresh_token"))
        .map(str::to_owned)
        .or_else(|| body.and_then(|b| b.0.refresh_token))
        .ok_or(CoreError::Unauthorized)?;

    let claims = validate_token(&refresh_token, &state.config().jwt_secret)?;

    let new_claims = Claims {
        sub: claims.sub,
        email: claims.email,
        role: claims.role,
        exp: 0,
        iat: 0,
    };

    let access = generate_access_token(&new_claims, &state.config().jwt_secret)?;
    let refresh = generate_refresh_token(&new_claims, &state.config().jwt_secret)?;
    let csrf_value = random_token();

    let headers = build_auth_headers(&access, &refresh, &csrf_value)?;

    let body = AuthResponse {
        user: UserResponse {
            id: new_claims.sub,
            email: new_claims.email,
            role: new_claims.role,
            first_name: String::new(),
            last_name: String::new(),
        },
        access_token: Some(access),
        refresh_token: Some(refresh),
        csrf_token: Some(csrf_value),
    };

    Ok((headers, Json(ApiResponse::ok(body))))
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

    Ok(Json(ApiResponse::ok(UserResponse {
        id: user.id.to_string(),
        email: user.email,
        role: user.role,
        first_name: user.first_name,
        last_name: user.last_name,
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

    Ok(Json(ApiResponse::ok(ProfileResponse {
        user: UserResponse {
            id: user.id.to_string(),
            email: user.email,
            role: user.role,
            first_name: user.first_name,
            last_name: user.last_name,
        },
        addresses: address_responses,
    })))
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub first_name: String,
    pub last_name: String,
    pub email: String,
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

    let email = normalize_email(&body.email);
    let user = repo
        .update_profile(user_id, &body.first_name, &body.last_name, &email)
        .await?;

    Ok(Json(ApiResponse::ok(UserResponse {
        id: user.id.to_string(),
        email: user.email,
        role: user.role,
        first_name: user.first_name,
        last_name: user.last_name,
    })))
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
    auth: AuthUser,
) -> Result<(HeaderMap, Json<ApiResponse<LogoutResponse>>), CoreError> {
    tracing::info!(user_id = %auth.user_id, "User logged out");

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

    if body.new_password.len() < 8
        || !body.new_password.chars().any(char::is_uppercase)
        || !body.new_password.chars().any(char::is_lowercase)
        || !body.new_password.chars().any(|c| c.is_ascii_digit())
    {
        return Err(CoreError::Validation(
            "Password must be at least 8 characters with uppercase, lowercase, and a digit".into(),
        ));
    }

    let repo = state.user_repo();
    let user = repo
        .find_by_id(user_id)
        .await?
        .ok_or(CoreError::NotFound("User not found".into()))?;

    let parsed_hash = PasswordHash::new(&user.password_hash)
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid password hash")))?;

    Argon2::default()
        .verify_password(body.current_password.as_bytes(), &parsed_hash)
        .map_err(|_| CoreError::Unauthorized)?;

    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let new_hash = Argon2::default()
        .hash_password(body.new_password.as_bytes(), &salt)
        .map_err(|e: argon2::password_hash::Error| CoreError::Internal(e.into()))?
        .to_string();

    repo.update_password(user_id, &new_hash).await?;

    tracing::info!(user_id = %user_id, "Password changed");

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
        let token =
            generate_password_reset_token(&user.id.to_string(), &state.config().jwt_secret)?;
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
        } else {
            // Email not configured — return the token so it can be used in dev.
            return Ok(Json(ApiResponse::ok(serde_json::json!({
                "message": "Email not configured — returning reset token (dev mode)",
                "reset_token": token,
                "reset_link": reset_link,
            }))));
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
    if body.new_password.len() < 8
        || !body.new_password.chars().any(char::is_uppercase)
        || !body.new_password.chars().any(char::is_lowercase)
        || !body.new_password.chars().any(|c| c.is_ascii_digit())
    {
        return Err(CoreError::Validation(
            "Password must be at least 8 characters with uppercase, lowercase, and a digit".into(),
        ));
    }

    let claims = validate_password_reset_token(&body.token, &state.config().jwt_secret)?;
    let user_id: Uuid = claims
        .sub
        .parse()
        .map_err(|_| CoreError::BadRequest("Invalid reset token".into()))?;

    let salt = SaltString::generate(&mut argon2::password_hash::rand_core::OsRng);
    let new_hash = Argon2::default()
        .hash_password(body.new_password.as_bytes(), &salt)
        .map_err(|e: argon2::password_hash::Error| CoreError::Internal(e.into()))?
        .to_string();

    let repo = state.user_repo();
    repo.update_password(user_id, &new_hash).await?;

    tracing::info!(user_id = %user_id, "Password reset via email token");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "message": "Password reset successfully"
    }))))
}

#[derive(Debug, Serialize)]
pub struct LogoutResponse {
    pub message: String,
}
