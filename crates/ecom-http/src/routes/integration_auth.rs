//! App marketplace integration auth (G-PLATFORM-01).
//!
//! `IntegrationAuth` accepts two credential kinds on the public API:
//!   1. `Authorization: ApiKey <key>` — scopes from api_keys.permissions
//!   2. `Authorization: Bearer <opaque token>` — scopes from
//!      marketplace_tokens (app marketplace client_credentials flow)
//! Both funnel through [`IntegrationAuth::require`]; handlers stay
//! scope-name-identical.

use axum::extract::{FromRef, FromRequestParts, State};
use axum::Json;
use ecom_core::CoreError;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::state::AppState;

pub fn sha256_hex(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    hex::encode(h.finalize())
}

/// Resolved integration credentials: the scope list either way.
pub struct IntegrationAuth {
    pub scopes: Vec<String>,
}

impl IntegrationAuth {
    /// Enforce a required scope.
    pub fn require(&self, scope: &str) -> Result<(), CoreError> {
        if self.scopes.iter().any(|s| s == scope || s == "*") {
            Ok(())
        } else {
            Err(CoreError::Forbidden(format!(
                "integration credentials missing required scope: {scope}"
            )))
        }
    }
}

impl<S> FromRequestParts<S> for IntegrationAuth
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = CoreError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(CoreError::Unauthorized)?;

        let app = AppState::from_ref(state);
        if let Some(raw) = header.strip_prefix("ApiKey ") {
            let key = app
                .api_keys()
                .find_active_by_raw_key(raw)
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
                .ok_or(CoreError::Unauthorized)?;
            app.api_keys().touch_last_used(key.id).await;
            return Ok(Self { scopes: key.permissions });
        }
        if let Some(raw) = header.strip_prefix("Bearer ") {
            let hash = sha256_hex(raw);
            let repo = ecom_db::repositories::marketplace_repo::MarketplaceRepo::new(
                app.pool().clone(),
            );
            let scopes = repo
                .token_scopes(&hash)
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
                .ok_or(CoreError::Unauthorized)?;
            return Ok(Self { scopes });
        }
        Err(CoreError::Unauthorized)
    }
}

/// GET /api/v1/marketplace/directory — public listing of active apps
/// (name + scopes; no credentials).
pub async fn directory(
    State(state): State<AppState>,
) -> Result<Json<Value>, CoreError> {
    let repo = ecom_db::repositories::marketplace_repo::MarketplaceRepo::new(
        state.pool().clone(),
    );
    let rows = repo
        .list_directory()
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let apps: Vec<Value> = rows
        .iter()
        .map(|a| {
            json!({
                "name": a.name,
                "client_id": a.client_id,
                "scopes": a.scopes,
                "created_at": a.created_at,
            })
        })
        .collect();
    Ok(Json(json!({ "apps": apps })))
}

/// Issue an opaque access token for an app (client_credentials grant).
///
/// Body: `{"client_id", "client_secret"}`. Returns the token once.
pub async fn oauth_token(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, CoreError> {
    let client_id = body
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::BadRequest("client_id required".into()))?;
    let client_secret = body
        .get("client_secret")
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::BadRequest("client_secret required".into()))?;
    let grant = body
        .get("grant_type")
        .and_then(Value::as_str)
        .unwrap_or("client_credentials");
    if grant != "client_credentials" {
        return Err(CoreError::BadRequest(
            "unsupported grant_type (client_credentials only)".into(),
        ));
    }

    let secret_hash = sha256_hex(client_secret);
    let repo = ecom_db::repositories::marketplace_repo::MarketplaceRepo::new(
        state.pool().clone(),
    );
    let Some((app_id, scopes)) = repo
        .verify_credentials(client_id, &secret_hash)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
    else {
        return Err(CoreError::Unauthorized);
    };

    // Opaque token: 32 random bytes from two UUIDv4s, hex-encoded.
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(1);
    repo.insert_token(app_id, &sha256_hex(&token), &scopes, expires_at)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(json!({
        "access_token": token,
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": scopes.join(" "),
    })))
}
