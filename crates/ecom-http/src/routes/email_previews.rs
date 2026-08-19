//! Dev-only email preview endpoint.
//!
//! Renders every sendable email template with hardcoded dummy data so the
//! byte-exact HTML that ships can be reviewed (frontend `/preview/emails`
//! page) without sending anything. Flag-gated via
//! `EMAIL_PREVIEWS_ENABLED` (default off) — never enable in production.

use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_email::preview;
use serde::Deserialize;

use crate::state::AppState;

/// Query params: optional locale (defaults to the brand default).
#[derive(Debug, Deserialize)]
pub struct EmailPreviewsQuery {
    pub locale: Option<String>,
}

/// GET /api/v1/dev/email-previews?locale=en
///
/// Returns `[{template, label, sender, subject_key, subject, html}, …]` for
/// every registered template. Locale is clamped by `EmailGlobals::with_locale`
/// (outside the vetted allowlist → falls back to the brand default).
pub async fn list_email_previews(
    Query(q): Query<EmailPreviewsQuery>,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<preview::EmailPreview>>>, CoreError> {
    if !state.config().email_previews_enabled {
        return Err(CoreError::NotFound(
            "Email previews are disabled (set EMAIL_PREVIEWS_ENABLED=true)".into(),
        ));
    }
    let Some(globals) = state.email_globals().cloned() else {
        return Err(CoreError::BadRequest(
            "Email globals are not configured on this instance".into(),
        ));
    };
    let locale = q.locale.unwrap_or_else(|| globals.locale.clone());
    let globals = globals.with_locale(locale);

    let previews = preview::render_all(&globals).map_err(|e| {
        CoreError::Internal(anyhow::anyhow!("Failed to render email previews: {e}"))
    })?;

    Ok(Json(ApiResponse::ok(previews)))
}
