//! Public email-related endpoints: one-click marketing unsubscribe.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use serde::Deserialize;

use ecom_db::repositories::email_suppression_repo::EmailSuppressionRepo;

use crate::state::AppState;

/// Query params for the one-click unsubscribe link.
#[derive(Debug, Deserialize)]
pub struct UnsubscribeQuery {
    /// Customer email address (percent-encoded in the link).
    pub email: String,
    /// HMAC-SHA256 token minted at send time.
    pub token: String,
}

/// GET /api/v1/emails/unsubscribe?email=...&token=...
///
/// Verifies the HMAC token, records a marketing opt-out for the address,
/// and returns a small confirmation page. Safe to visit from an email
/// client's link previewer (idempotent GET).
pub async fn unsubscribe(
    State(state): State<AppState>,
    Query(q): Query<UnsubscribeQuery>,
) -> impl IntoResponse {
    let brand = state.brand_config().brand.name.clone();
    let home = state.config().public_base_url.clone();

    let secret = &state.config().jwt_secret;
    if !ecom_email::unsubscribe::verify_unsubscribe_token(&q.email, &q.token, secret) {
        return (
            StatusCode::BAD_REQUEST,
            Html(page(
                &brand,
                &home,
                "Invalid unsubscribe link",
                "This link is invalid or has expired. If the problem persists, \
                 email our support team and we will remove you from our list.",
            )),
        );
    }

    let repo = EmailSuppressionRepo::new(state.pool().clone());
    match repo.suppress(&q.email).await {
        Ok(()) => (
            StatusCode::OK,
            Html(page(
                &brand,
                &home,
                "You're unsubscribed",
                "You will no longer receive marketing emails from us. \
                 Order and shipping notifications are unaffected.",
            )),
        ),
        Err(e) => {
            tracing::error!(error = %e, email = %q.email, "Failed to record email suppression");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html(page(
                    &brand,
                    &home,
                    "Something went wrong",
                    "We couldn't process your unsubscribe request. \
                     Please try again or contact our support team.",
                )),
            )
        }
    }
}

/// Minimal, dependency-free confirmation page (system page — intentionally
/// not localized).
fn page(brand: &str, home: &str, title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{title} — {brand}</title>
  <style>
    body {{ font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif;
            background: #f8fafc; color: #0f172a; display: flex; align-items: center;
            justify-content: center; min-height: 100vh; margin: 0; }}
    main {{ background: #fff; border: 1px solid #e2e8f0; border-radius: 16px;
            padding: 40px; max-width: 440px; text-align: center; }}
    h1 {{ font-size: 22px; margin: 0 0 12px 0; }}
    p {{ font-size: 15px; line-height: 1.5; color: #475569; }}
    a {{ color: #2563eb; }}
  </style>
</head>
<body>
  <main>
    <h1>{title}</h1>
    <p>{body}</p>
    <p><a href="{home}">Back to {brand}</a></p>
  </main>
</body>
</html>"#
    )
}
