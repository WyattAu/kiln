//! API contract: `OpenAPI` 3 generation (code-first via utoipa).
//!
//! The mobile app, web app, and static pages deploy independently and
//! consume this API as an external product — the generated contract is
//! their single source of truth. Because the spec derives from the Rust
//! handlers themselves, it can never drift from the implementation.
//!
//! Convention: every PUBLIC `/api/v1` route gains a `#[utoipa::path]`
//! annotation when touched (ratchet, not big-bang). Admin routes are
//! intentionally excluded — first-party only, no stability promise.
//! The schema is served at `GET /api/v1/openapi.json`.

use axum::Json;
use serde_json::Value;
use utoipa::OpenApi;

/// The generated `OpenAPI` document.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "ecom-engine API",
        description = "Shared e-commerce engine API. Generated code-first from the Rust \
                       handlers — the served spec is always the truth.",
        version = env!("CARGO_PKG_VERSION"),
    ),
    paths(
        crate::routes::health::health,
        crate::routes::payments::list_coins,
        crate::routes::products::list_products,
        crate::routes::auth::login,
        crate::routes::auth::register,
        crate::routes::auth::refresh,
        crate::routes::orders::create_order,
        crate::routes::menu::availability,
        crate::routes::menu::prep_quote,
    ),
    tags(
        (name = "health", description = "Liveness and readiness probes"),
        (name = "payments", description = "Payment creation and status"),
        (name = "products", description = "Product catalog browsing"),
        (name = "menu", description = "Food-ops menu availability, prep quotes, 86'ing"),
        (name = "auth", description = "Customer/staff authentication"),
        (name = "orders", description = "Order creation and status"),
    )
)]
pub struct ApiDoc;

/// Serve the `OpenAPI` 3 document as JSON.
///
/// # Panics
///
/// Never — utoipa's JSON serialization is infallible for the derived
/// document.
pub async fn openapi_json() -> Json<Value> {
    match ApiDoc::openapi().to_json() {
        Ok(json) => Json(
            serde_json::from_str::<Value>(&json)
                .unwrap_or_else(|_| Value::String("openapi generation failed".into())),
        ),
        Err(error) => {
            tracing::error!(%error, "failed to serialize OpenAPI document");
            Json(Value::String("openapi generation failed".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_document_is_valid_and_versioned() {
        let doc = ApiDoc::openapi()
            .to_json()
            .expect("generated spec serializes");
        let v: Value = serde_json::from_str(&doc).expect("generated spec is valid JSON");
        assert!(
            v["openapi"].as_str().is_some_and(|s| s.starts_with("3.")),
            "spec should declare an OpenAPI 3.x version"
        );
        assert!(v["paths"]["/api/v1/health"].is_object());
        assert!(v["paths"]["/api/v1/payments/coins"].is_object());
        assert!(
            v["info"]["version"].as_str().is_some_and(|s| !s.is_empty()),
            "spec carries the crate version"
        );
    }
}
