//! Route definitions and composition.

use crate::state::AppState;
use axum::{
    Router,
    extract::{FromRequestParts, Path as AxumPath},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::{delete, get, patch, post, put},
};
use tower_http::compression::predicate::Predicate as _;

mod activity;
mod admin_abandoned_carts;
mod admin_abandoned_checkouts;
mod admin_api_keys;
mod admin_batches;
mod admin_blog_posts;
mod admin_campaigns;
mod admin_claims;
mod admin_clickhouse;
mod admin_emails;
mod admin_features;
mod admin_fraud;
mod admin_fsms;
mod admin_keel;
mod admin_marketplace;
mod admin_orders;
mod admin_osint;
mod admin_payments;
mod admin_pricing;
mod admin_products;
mod admin_stream;
mod admin_subscriptions;
mod admin_theme;
mod admin_vendors;
mod admin_views;
mod admin_webhooks;
mod admin_workers;
mod affiliates;
mod alerts;
mod analytics;
mod analytics_enhanced;
mod audit;
pub(crate) mod auth;
mod bacs_dd;
mod batch_lookup;
mod blog_posts;
mod chat;
mod checkout_sessions;
mod consent;
mod contact;
mod content_blocks;
#[cfg(feature = "delivery")]
pub(crate) mod courier;
mod creator;
mod customers;
#[cfg(feature = "delivery")]
pub(crate) mod dispatch;
mod email_previews;
mod email_tracking;
mod emails;
mod export;
pub mod feeds;
pub mod fena;
mod fx;
mod gdpr;
mod gocardless;
mod group_sessions;
pub(crate) mod health;
mod integration_auth;
mod internal_rollup;
mod loyalty;
mod loyalty_redeem;
pub(crate) mod menu;
mod merchant_feed;
mod notifications;
mod notify_wire;
mod og_image;
pub(crate) mod orders;
pub(crate) mod payments;
mod paypal;
pub(crate) mod products;
mod promo_codes;
pub mod public_api;
mod purchase_orders;
pub(crate) mod push;
mod realtime;
mod refunds;
mod resend_webhook;
mod reviews;
mod revolut;
#[cfg(feature = "delivery")]
pub(crate) mod rider;
#[cfg(feature = "delivery")]
mod rider_dispatch;
mod seo;
#[cfg(feature = "service")]
pub(crate) mod service;
mod shipping;
mod stock;
mod store_credit;
pub(crate) mod stripe;
mod subscriptions;
mod tax;
mod tenant_config;
mod tier_pricing_calc;
mod trust;
mod vendor_portal;
mod wallid;
pub mod webhook_ledger;
mod wishlist;
mod workflows;

/// Build the top-level router with all routes.
///
/// Takes the state to bake the admin-zone structural guard in (see
/// [`admin_zone_guard`]); callers still apply their own
/// `.with_state(...)` as before.
pub fn routes(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/", get(root_handler))
        .route("/health", get(health::health))
        .route("/uploads/{*path}", get(serve_upload))
        .route("/og/{slug}", get(og_image::og_image))
        .nest(
            "/api/v1",
            // Structural fail-safe for the admin surface (see
            // `admin_zone_guard`): applies to every route registered in
            // `api_v1`, belt-and-suspenders with the per-handler
            // `RequireAdmin` extractors.
            api_v1(state),
        )
        // Idempotency-Key intake for order/payment creation (see
        // `middleware::idempotency`). Pass-through for every other
        // request; zero wiring required by brand binaries.
        .layer(axum::middleware::from_fn(
            crate::middleware::idempotency::idempotency_guard,
        ))
        // Response compression (gzip + brotli via Accept-Encoding).
        // Skips `text/event-stream`: compressing SSE buffers event
        // delivery. Skips small bodies (<1 KB) where framing costs
        // more than the bytes saved.
        .layer(
            tower_http::compression::CompressionLayer::new()
                .gzip(true)
                .br(true)
                .compress_when(
                    tower_http::compression::predicate::SizeAbove::new(1024).and(
                        tower_http::compression::predicate::NotForContentType::new(
                            "text/event-stream",
                        ),
                    ),
                ),
        )
        // Fail slow handlers at 60 s. Applies to response HEADERS, not
        // body streams — SSE/WS handlers return headers in milliseconds
        // and stream for minutes, so long-lived streams are unaffected.
        // 503 (not 408): overloaded clients should back off and retry.
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            std::time::Duration::from_mins(1),
        ))
        // Reject absurd bodies before buffering (matches the 5 MB
        // fingerprint ceiling in the idempotency guard).
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            5 * 1024 * 1024,
        ))
        // Request ID generation + echo. Downstream logging picks the
        // header up for cross-service correlation.
        .layer(tower_http::request_id::SetRequestIdLayer::new(
            axum::http::HeaderName::from_static("x-request-id"),
            tower_http::request_id::MakeRequestUuid,
        ))
        .layer(tower_http::request_id::PropagateRequestIdLayer::new(
            axum::http::HeaderName::from_static("x-request-id"),
        ))
        // Panic catcher (outermost of the fallible layers): a panicking
        // handler becomes a JSON 500, never a dropped connection.
        // Panics are also forwarded to Sentry when a brand initialized
        // it via `telemetry::init_sentry` (no-op otherwise).
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(
            |err: Box<dyn std::any::Any + Send + 'static>| {
                tracing::error!("handler panicked (caught at edge)");
                sentry::capture_message("handler panicked (caught at edge)", sentry::Level::Fatal);
                let _ = err;
                axum::response::Json(serde_json::json!({
                    "status": "error",
                    "error": {"code": "INTERNAL_ERROR", "message": "Internal server error"},
                }))
                .into_response()
            },
        ))
        // Bulkhead for slow lanes (analytics rollups, exports, GDPR
        // dumps): capped at MAX_SLOW_REQUESTS (default 4) so dashboard
        // widgets can never monopolize the DB pool and starve checkout.
        // Inside admission (shed globally first, then per-lane).
        .layer(axum::middleware::from_fn(
            crate::middleware::bulkhead::bulkhead_guard,
        ))
        // Admission control (see `middleware::admission`): shed excess
        // concurrency at the edge with 429 + Retry-After. Outermost —
        // shed before any buffering/fingerprinting work happens.
        .layer(axum::middleware::from_fn(
            crate::middleware::admission::admission_guard,
        ))
        // HTTP request metrics (rate, latency, in-flight) — outermost so
        // measurements include every inner layer, shed 429s included.
        // Feeds `GET /api/v1/metrics` (admin-gated Prometheus text).
        .layer(axum::middleware::from_fn(
            crate::middleware::metrics::metrics_middleware,
        ))
}

/// Path predicate for the admin zone guard.
///
/// The guard runs inside the `/api/v1` nest, so the prefix is already
/// stripped — admin paths arrive as `/admin/...`.
#[must_use]
pub fn is_admin_zone(path: &str) -> bool {
    path == "/admin" || path.starts_with("/admin/")
}

/// Structural fail-safe for the admin surface.
///
/// Every admin handler already enforces authorization via extractors
/// (`RequireAdmin` / `RequireAdminOrManager`). This layer is the belt to
/// those suspenders: it rejects any admin-path request that carries
/// neither an admin/manager user credential nor a valid API key, so a
/// future handler that forgets its extractor cannot expose an
/// unauthenticated admin endpoint — admin authz fails closed instead of
/// relying on per-handler convention across ~100 registrations.
///
/// It deliberately checks the WEAKER credential (`admin_or_manager`);
/// stricter per-route requirements remain the extractors' job.
async fn admin_zone_guard(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, ecom_core::CoreError> {
    use crate::middleware::auth::{ApiKeyAuth, AuthUser};

    if !is_admin_zone(req.uri().path()) {
        return Ok(next.run(req).await);
    }

    let (mut parts, body) = req.into_parts();
    match AuthUser::from_request_parts(&mut parts, &state).await {
        Ok(auth) if auth.role.is_admin_or_manager() => {}
        // Marketplace vendor staff ride the admin zone for their scoped
        // surfaces (orders, menu ops, summary). The structural guard lets
        // them through; per-route `VendorScope` extractors still force
        // server-side vendor filtering, and admin-only handlers (refunds,
        // exports, invoices) keep their own `RequireAdmin` rejection.
        Ok(auth) if auth.role.is_vendor_scoped() => {}
        Ok(auth) => {
            tracing::warn!(
                user_id = %auth.user_id,
                role = ?auth.role,
                "admin-zone request from non-admin user rejected by structural guard"
            );
            return Err(ecom_core::CoreError::Forbidden(
                "Admin access required".into(),
            ));
        }
        Err(user_err) => {
            // Bearer API keys are not user JWTs — give them their own
            // chance before rejecting (per-route scope checks still apply
            // in the handler).
            if ApiKeyAuth::from_request_parts(&mut parts, &state)
                .await
                .is_err()
            {
                tracing::warn!(path = %parts.uri.path(), "unauthenticated admin-zone request rejected by structural guard");
                return Err(user_err);
            }
        }
    }

    let req = axum::extract::Request::from_parts(parts, body);
    Ok(next.run(req).await)
}

/// Root handler — returns service info so visiting the API URL directly
/// doesn't produce a 404/405 error in browsers.
///
/// Brand-agnostic: name and domain come from the brand config so every
/// brand repo sharing this engine reports its own identity.
async fn root_handler(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
) -> impl IntoResponse {
    let identity = state.brand_config().brand.clone();
    axum::response::Json(serde_json::json!({
        "service": identity.name,
        "status": "running",
        "docs": "/api/v1/health",
        "website": format!("https://{}", identity.domain),
    }))
}

/// Serve uploaded files with immutable cache headers.
///
/// Path traversal is prevented by stripping all non-`Normal` components (which removes `..`,
/// `/`, and prefix components) and then verifying the canonicalized path stays within `uploads/`.
pub async fn serve_upload(AxumPath(path): AxumPath<String>) -> impl IntoResponse {
    // Strip non-normal components (removes "..", "/", and prefix components)
    let normalized = std::path::Path::new(&path)
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect::<std::path::PathBuf>();

    let full_path = std::path::PathBuf::from("uploads").join(&normalized);

    // Canonicalize and verify the resolved path is still under uploads/
    let Ok(canonical) = std::fs::canonicalize(&full_path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let Ok(uploads_root) = std::fs::canonicalize("uploads") else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    if !canonical.starts_with(&uploads_root) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }

    if !canonical.exists() || !canonical.is_file() {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }

    let mime_type = match full_path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    };

    std::fs::read(&full_path).map_or_else(
        |_| (StatusCode::INTERNAL_SERVER_ERROR, "Read error").into_response(),
        |bytes| {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static(mime_type),
            );
            headers.insert(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
            (headers, bytes).into_response()
        },
    )
}

/// Metrics endpoint — admin only. Returns Prometheus exposition format.
async fn metrics_handler(_auth: crate::middleware::auth::RequireAdmin) -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        crate::metrics_registry::gather_metrics(),
    )
}

#[allow(clippy::too_many_lines)]
fn api_v1(state: AppState) -> Router<AppState> {
    Router::new()
        // Delivery vertical (courier runs, dispatch, riders, lockers)
        // — empty unless the `delivery` feature is enabled.
        .merge(delivery_routes())
        // Trade-services vertical (resources, quotes, self-booking) —
        // empty unless the `service` feature is enabled.
        .merge(service_routes())
        // Metrics (Prometheus exposition format) — admin only
        .route("/metrics", get(metrics_handler))
        // Health
        .route("/health", get(health::health))
        .route("/health/db", get(health::health_db))
        .route("/health/readyz", get(health::readiness))
        // Tenant config (public, no auth)
        .route("/tenant/config", get(tenant_config::tenant_config))
        // Auth — stricter per-IP rate limit (login brute-force surface)
        .merge(
            Router::new()
                // Auth
                .route("/auth/login", post(auth::login))
                .route("/auth/register", post(auth::register))
                .route("/auth/register/rider", post(auth::register_rider))
                .route("/auth/logout", post(auth::logout))
                .route("/auth/refresh", post(auth::refresh))
                .route("/auth/me", get(auth::me))
                .route("/auth/change-password", post(auth::change_password))
                .route("/auth/forgot-password", post(auth::forgot_password))
                .route("/auth/reset-password", post(auth::reset_password))
                // ecom-auth: session management (device listing + revocation)
                .route("/auth/sessions", get(auth::list_sessions))
                .route("/auth/sessions/revoke-all", post(auth::revoke_all_sessions))
                .route("/auth/sessions/{id}", delete(auth::revoke_session))
                // ecom-auth: MFA
                .route("/auth/mfa/totp/enroll", post(auth::totp_enroll))
                .route("/auth/mfa/totp/confirm", post(auth::totp_confirm))
                .route("/auth/mfa/totp/disable", post(auth::totp_disable))
                .route("/auth/mfa/verify", post(auth::mfa_verify))
                // ecom-auth: WebAuthn passkeys
                .route(
                    "/auth/webauthn/register/options",
                    post(auth::webauthn_register_options),
                )
                .route(
                    "/auth/webauthn/register",
                    post(auth::webauthn_register_finish),
                )
                .route(
                    "/auth/webauthn/auth/options",
                    post(auth::webauthn_auth_options),
                )
                .route("/auth/webauthn/auth", post(auth::webauthn_auth_finish))
                // ecom-auth: email verification (never gates checkout)
                .route("/auth/verify-email", post(auth::verify_email))
                .route("/auth/verify-email/resend", post(auth::resend_verification))
                // ecom-auth: step-up ("sudo mode") for sensitive operations
                .route("/auth/step-up", post(auth::step_up))
                // ecom-auth: email change (dual-confirm) + referral view
                .route(
                    "/auth/email-change/request",
                    post(auth::email_change_request),
                )
                .route(
                    "/auth/email-change/confirm",
                    post(auth::email_change_confirm),
                )
                .route("/account/referral", get(auth::referral_code))
                .route(
                    "/auth/profile",
                    get(auth::get_profile).put(auth::update_profile),
                )
                .route("/auth/profile/address", post(auth::create_address))
                .route(
                    "/auth/profile/address/{id}",
                    put(auth::update_address).delete(auth::delete_address),
                )
                // Public Products
                .layer(crate::middleware::rate_limit::RateLimitLayer::new(
                    crate::middleware::rate_limit::RateLimiter::auth_limiter(),
                )),
        )
        .route("/products", get(products::list_products))
        .route("/products/search", get(products::search_products))
        .route("/search/dishes", get(products::semantic_dish_search))
        .route(
            "/admin/search/backfill",
            post(products::backfill_embeddings),
        )
        .route("/products/suggest", get(products::search_suggestions))
        .route("/products/feed.xml", get(merchant_feed::merchant_feed))
        .route("/products/popular", get(products::popular_products))
        .route(
            "/products/{slug}/redirect",
            get(products::get_product_slug_redirect),
        )
        .route("/products/{slug}", get(products::get_product_by_slug))
        .route(
            "/products/{slug}/full",
            get(products::get_product_by_slug_full),
        )
        .route(
            "/products/{slug}/reviews",
            get(reviews::list_product_reviews),
        )
        .route("/vendors/{slug}/reviews", get(reviews::list_vendor_reviews))
        .route("/products/{slug}/related", get(products::related_products))
        .route("/products/{slug}/similar", get(products::similar_products))
        .route("/config", get(products::get_config))
        // Public Orders
        .route("/orders", post(orders::create_order))
        .route("/orders/validate", post(orders::validate_cart))
        .route("/orders/validate-prices", post(orders::validate_prices))
        .route(
            "/orders/calculate-tier-pricing",
            post(tier_pricing_calc::calculate_tier_pricing),
        )
        .route(
            "/orders/validate-promo",
            post(promo_codes::validate_promo_code),
        )
        .route("/orders/lookup", post(orders::lookup_order))
        .route("/orders/review-ticket", post(orders::review_ticket))
        .route("/push/subscribe", post(push::subscribe))
        .route("/push/unsubscribe", delete(push::unsubscribe))
        .route(
            "/orders/{token}/pickup-code",
            post(orders::verify_pickup_code),
        )
        .route("/orders/{token}/door-open", post(orders::door_open))
        .route(
            "/orders/{token}/chat",
            get(chat::get_customer_chat).post(chat::post_customer_chat),
        )
        .route("/orders/preview", post(fx::preview_order))
        .route(
            "/checkout-sessions",
            post(checkout_sessions::upsert_checkout_session),
        )
        .route("/orders/{token}", get(orders::get_order_by_token))
        .route("/orders/{token}/redeem-promo", post(orders::redeem_promo))
        // Customer self-service (Waves E4/E6)
        .route("/orders/{token}/cancel", post(orders::cancel_by_token))
        // Group ordering (Wave F1, `group_order` feature-gated)
        .route(
            "/orders/group-sessions",
            post(group_sessions::create_session),
        )
        .route(
            "/orders/group-sessions/{code}",
            get(group_sessions::get_session),
        )
        .route(
            "/orders/group-sessions/{code}/join",
            post(group_sessions::join),
        )
        .route(
            "/orders/group-sessions/{code}/items",
            post(group_sessions::add_item),
        )
        .route(
            "/orders/group-sessions/{code}/pay",
            post(group_sessions::pay_share),
        )
        .route(
            "/orders/group-sessions/{code}/place",
            post(group_sessions::place),
        )
        .route(
            "/orders/group-sessions/{code}/cancel",
            post(group_sessions::cancel),
        )
        .route(
            "/orders/{token}/rider-location",
            get(orders::rider_location_by_token),
        )
        // Customer Order History (requires auth)
        .route("/orders/history", get(orders::order_history))
        .route(
            "/orders/history/{order_number}",
            get(orders::order_history_detail),
        )
        .route("/orders/{id}/review", post(reviews::submit_review))
        // Customer Refunds (auth required)
        .route(
            "/orders/{order_id}/refund/request",
            post(refunds::request_refund),
        )
        .route("/orders/{order_id}/refunds", get(refunds::list_my_refunds))
        // B2B Purchase Orders (auth required, customer role)
        .route("/orders/po", post(purchase_orders::submit_purchase_order))
        // Customer Wishlist (auth required)
        .route(
            "/wishlist",
            get(wishlist::list_wishlist).delete(wishlist::clear_wishlist),
        )
        .route("/wishlist/count", get(wishlist::wishlist_count))
        .route(
            "/wishlist/contains/{product_id}",
            get(wishlist::wishlist_contains),
        )
        .route(
            "/wishlist/{product_id}",
            post(wishlist::add_to_wishlist).delete(wishlist::remove_from_wishlist),
        )
        // Notification Preferences (auth required)
        .route(
            "/notifications/preferences",
            get(notifications::get_preferences).patch(notifications::update_preferences),
        )
        // Public Payments
        .route("/payments", post(payments::create_payment))
        .route("/payments/coins", get(payments::list_coins))
        // Machine-readable API contract, generated code-first (see
        // `crate::openapi`). Consumed by the independently deployed
        // mobile/web frontends for client generation.
        .route("/openapi.json", get(crate::openapi::openapi_json))
        // Food-ops menu surface (dayparts, prep quotes, 86'ing) —
        // runtime-gated on features.food_ops per handler.
        .route("/menu/availability", get(menu::availability))
        .route("/menu/prep-quote", post(menu::prep_quote))
        .route(
            "/admin/menu/{variant_id}/sold-out",
            post(menu::mark_sold_out).delete(menu::revive),
        )
        .route("/admin/menu/sold-out/bulk", post(menu::bulk_sold_out))
        .route(
            "/admin/menu/{variant_id}/ops",
            axum::routing::put(menu::set_ops),
        )
        // WebSocket realtime fan-out (feature-gated; a plain 404 handler
        // when the feature is off — see `routes/realtime.rs`).
        .route("/realtime/ws", get(realtime_ws_route()))
        .route("/payments/rates", get(payments::get_rates))
        .route("/fx/rates", get(fx::get_fx_rates))
        .route("/payments/{id}", get(payments::get_payment))
        .route("/payments/{id}/stream", get(payments::payment_stream))
        // FENA Bank Transfer (ENABLED — open banking payments)
        .route("/fena/payment/create", post(fena::create_payment))
        .route(
            "/fena/payment/verify/{order_id}",
            post(fena::verify_payment),
        )
        .route("/fena/status/{order_id}", get(fena::get_status))
        .route("/fena/webhook", post(fena::webhook))
        // NOTE: the NiftiPay brand rail moved to the Kingston backend
        // binary (kp_ecom/binary/src/routes/niftipay.rs) — routes merge
        // onto this router with the same State<AppState>.
        // Wire transfer — customer "Transfer Complete" button. Raises a
        // flag + Telegram ping; never marks an order paid.
        .route("/wire/notify", post(notify_wire::notify_wire_payment))
        .route("/revolut/payment/create", post(revolut::create_payment))
        .route("/revolut/payment/notify", post(revolut::notify_payment))
        // Bacs Direct Debit (provider-agnostic DD bureau integration)
        .route("/bacs-dd/status/{order_id}", get(bacs_dd::payment_status))
        .route("/bacs-dd/webhook", post(bacs_dd::webhook))
        // GoCardless Direct Debit (ACTIVE — kept for subscription billing)
        .route("/gocardless/create", post(gocardless::create_redirect_flow))
        .route(
            "/gocardless/complete",
            get(gocardless::complete_redirect_flow),
        )
        .route("/gocardless/diagnostic", get(gocardless::diagnostic))
        // GoCardless Instant Bank Pay (DISABLED — replaced by FENA)
        // Code preserved. Re-enable by uncommenting:
        // .route("/gocardless/ibp/create", post(gocardless::create_ibp))
        // .route("/gocardless/ibp-complete", get(gocardless::complete_ibp))
        .route("/gocardless/status/{order_id}", get(gocardless::get_status))
        .route("/gocardless/webhook", post(gocardless::webhook))
        .route("/resend/webhook", post(resend_webhook::webhook))
        // Public Stock
        .route("/stock/{variant_id}", get(stock::check_stock))
        .route("/stock/bulk", post(stock::bulk_stock))
        .route("/stock/alerts", get(stock::stock_alerts))
        // Public Batch Lookup (no auth)
        .route(
            "/batches/lookup/{batch_number}",
            get(batch_lookup::lookup_batch),
        )
        .route(
            "/address/postcode/{postcode}",
            get(shipping::address_lookup),
        )
        // Tax
        .route("/tax/calculate", post(tax::calculate_tax_route))
        // Public Blog
        .route("/blog", get(blog_posts::list_blog_posts))
        .route("/blog/{slug}", get(blog_posts::get_blog_post))
        // Customer Subscriptions (auth required)
        .route("/subscriptions", get(subscriptions::list_my_subscriptions))
        .route("/subscriptions", post(subscriptions::create_subscription))
        .route(
            "/subscriptions/{id}",
            get(subscriptions::get_my_subscription).patch(subscriptions::update_my_subscription),
        )
        .route(
            "/subscriptions/{id}/pause",
            post(subscriptions::pause_my_subscription),
        )
        .route(
            "/subscriptions/{id}/cancel",
            post(subscriptions::cancel_my_subscription),
        )
        .route(
            "/subscriptions/{id}/setup-mandate",
            post(subscriptions::setup_mandate),
        )
        // Contact
        .route("/contact", post(contact::send_contact))
        // NOTE: POST /analytics/consent is registered in the BINARY
        // (binary/src/main.rs) — do NOT duplicate here (route conflict = boot panic).
        // Email preferences (public)
        .route("/emails/unsubscribe", get(emails::unsubscribe))
        // Account GDPR (auth required)
        .route("/account/credit", get(store_credit::balance))
        .route("/reviews/featured", get(trust::featured_reviews))
        .route("/consent/receipt", post(consent::record_consent))
        .route("/email/click/{token}", get(email_tracking::track_click))
        .route("/email/open/{token}", get(email_tracking::track_open))
        .route("/trust/stats", get(trust::trust_stats))
        .route("/account/creator", get(creator::my_profile))
        .route("/account/creator/apply", post(creator::apply))
        .route("/account/credit/history", get(store_credit::history))
        .route("/account/export", get(gdpr::self_export))
        .route("/account/erasure", post(gdpr::self_erasure))
        // GDPR
        .route("/gdpr/orders/{email}", get(gdpr::order_history))
        .route("/gdpr/export/{email}", get(gdpr::data_export))
        .route("/gdpr/erasure", post(gdpr::request_erasure))
        // Admin Products
        .route(
            "/admin/products",
            get(admin_products::list_products).post(admin_products::create_product),
        )
        .route(
            "/admin/products/rankings",
            get(admin_products::list_rankings).post(admin_products::set_rankings),
        )
        .route(
            "/admin/products/{id}",
            get(admin_products::get_product)
                .patch(admin_products::update_product)
                .delete(admin_products::delete_product),
        )
        .route(
            "/admin/products/{id}/images",
            post(admin_products::upload_images),
        )
        .route(
            "/admin/products/{id}/images/{index}",
            delete(admin_products::delete_image),
        )
        .route(
            "/admin/products/{id}/variants",
            post(admin_products::create_variant),
        )
        .route("/admin/variants/batch", get(admin_products::batch_variants))
        .route(
            "/admin/variants/{id}",
            patch(admin_products::update_variant)
                .delete(admin_products::delete_variant)
                .put(admin_products::toggle_variant_active),
        )
        .route(
            "/admin/products/{product_id}/variants/{variant_id}/image",
            post(admin_products::upload_variant_image),
        )
        .route(
            "/admin/variants/{id}/image",
            delete(admin_products::delete_variant_image),
        )
        // Admin Batches
        .route(
            "/admin/api-keys",
            get(admin_api_keys::list).post(admin_api_keys::create),
        )
        .route("/admin/api-keys/{id}", delete(admin_api_keys::delete))
        .route("/admin/api-keys/{id}/usage", get(admin_api_keys::usage))
        .route(
            "/admin/store-credit/{user_id}",
            get(store_credit::admin_view),
        )
        .route("/admin/store-credit/grant", post(store_credit::admin_grant))
        .route("/admin/creators", get(creator::admin_list))
        .route(
            "/admin/creators/{user_id}/approve",
            post(creator::admin_approve),
        )
        .route(
            "/admin/creators/{user_id}/reject",
            post(creator::admin_reject),
        )
        .route(
            "/admin/creators/{user_id}/bonus",
            post(creator::admin_bonus),
        )
        .route(
            "/admin/batches",
            get(admin_batches::list_batches).post(admin_batches::create_batch),
        )
        .route("/admin/batches/expiring", get(admin_batches::list_expiring))
        .route(
            "/admin/fsms/logs",
            get(admin_fsms::list_logs).post(admin_fsms::create_log),
        )
        .route(
            "/admin/batches/expiry",
            get(admin_batches::batch_expiry_dashboard),
        )
        .route(
            "/admin/batches/recalculate",
            post(admin_batches::recalculate_stock),
        )
        .route(
            "/admin/batches/{id}",
            get(admin_batches::get_batch)
                .patch(admin_batches::update_batch)
                .delete(admin_batches::delete_batch),
        )
        .route(
            "/admin/batches/{id}/stock",
            get(admin_batches::get_batch_stock),
        )
        .route(
            "/admin/batches/{id}/reservations",
            get(admin_batches::get_batch_reservations),
        )
        .route(
            "/admin/batches/{id}/coa",
            post(admin_batches::upload_coa).get(admin_batches::download_coa),
        )
        .route(
            "/admin/batches/{id}/certificates",
            get(admin_batches::get_batch_certificates),
        )
        .route(
            "/admin/batches/{id}/status",
            post(admin_batches::update_batch_status),
        )
        .route("/admin/batches/counts", get(admin_batches::batch_counts))
        .route("/admin/batches/summary", get(admin_batches::batch_summary))
        .route(
            "/admin/batches/expiring-alerts",
            get(admin_batches::expiring_batches_with_alerts),
        )
        .route(
            "/admin/batches/product/{product_id}",
            get(admin_batches::batches_by_product),
        )
        // Admin Orders
        .route(
            "/admin/orders/bulk-status",
            post(admin_orders::bulk_update_status),
        )
        .route("/admin/orders", get(admin_orders::list_orders))
        .route(
            "/admin/orders/pending-reservations",
            get(admin_orders::pending_reservations),
        )
        .route("/admin/promotions", get(admin_orders::promotion_preview))
        .route("/admin/orders/export", get(admin_orders::export_orders))
        // Marketplace vendors (admin CRUD) + public directory.
        .route(
            "/admin/vendors",
            get(admin_vendors::admin_list).post(admin_vendors::admin_create),
        )
        .route("/admin/vendors/{id}", patch(admin_vendors::admin_update))
        .route("/vendors", get(admin_vendors::list_public))
        .route("/vendors/{slug}", get(admin_vendors::get_by_slug))
        .route("/vendors/{id}/slots", get(admin_vendors::vendor_slots))
        .route(
            "/vendors/{id}/fulfilment-options",
            get(admin_vendors::vendor_fulfilment_options),
        )
        .route(
            "/admin/orders/{id}",
            get(admin_orders::get_order).patch(admin_orders::update_order_status),
        )
        .route(
            "/admin/orders/{id}/chat",
            get(chat::get_admin_chat).post(chat::post_admin_chat),
        )
        .route("/admin/chat/unread", get(chat::unread_counts))
        .route(
            "/admin/orders/{id}/invoice",
            get(admin_orders::order_invoice),
        )
        .route(
            "/admin/orders/{id}/invoice/pdf",
            get(admin_orders::order_invoice_pdf),
        )
        .route(
            "/admin/orders/email/{email}",
            get(admin_orders::orders_by_email),
        )
        .route(
            "/admin/orders/{id}/cancel",
            post(admin_orders::cancel_order),
        )
        .route(
            "/admin/orders/{id}/confirm-payment",
            post(admin_orders::confirm_wire_payment),
        )
        .route(
            "/admin/orders/{id}/shipping-email",
            post(admin_orders::send_shipping_email),
        )
        .route(
            "/admin/orders/{id}/delivered-email",
            post(admin_orders::send_delivered_email),
        )
        .route(
            "/admin/orders/{id}/release-stock",
            post(admin_orders::release_stock),
        )
        .route(
            "/admin/orders/{id}/telegram-ping",
            post(admin_orders::send_telegram_ping),
        )
        // Admin B2B Purchase Orders
        .route(
            "/admin/purchase-orders",
            get(purchase_orders::list_purchase_orders),
        )
        .route(
            "/admin/purchase-orders/{id}",
            get(purchase_orders::get_purchase_order),
        )
        .route(
            "/admin/purchase-orders/{id}/status",
            patch(purchase_orders::update_purchase_order_status),
        )
        .route(
            "/admin/purchase-orders/{id}/invoice",
            get(purchase_orders::purchase_order_invoice),
        )
        // Admin Shipping
        .route("/admin/shipping/create", post(shipping::create_shipment))
        // Admin Payments
        .route("/admin/payments", get(admin_payments::list_payments))
        .route(
            "/admin/payments/pending",
            get(admin_payments::pending_payments),
        )
        .route("/admin/payments/stats", get(admin_payments::payment_stats))
        // Admin Subscriptions
        .route(
            "/admin/subscriptions",
            get(admin_subscriptions::list_subscriptions),
        )
        .route(
            "/admin/subscriptions/{id}",
            get(admin_subscriptions::get_subscription)
                .patch(admin_subscriptions::update_subscription_status),
        )
        .route(
            "/admin/subscriptions/{id}/details",
            patch(admin_subscriptions::update_subscription_details),
        )
        .route(
            "/admin/subscriptions/{id}/pause",
            post(admin_subscriptions::pause_subscription),
        )
        .route(
            "/admin/subscriptions/{id}/cancel",
            post(admin_subscriptions::cancel_subscription),
        )
        .route(
            "/admin/subscriptions/{id}/trigger-billing",
            post(admin_subscriptions::trigger_billing),
        )
        // Admin Analytics
        // NOTE: GET /admin/analytics/consent is registered in the BINARY
        .route("/admin/analytics/revenue", get(analytics::revenue))
        .route("/admin/analytics/summary", get(analytics::summary))
        .route(
            "/admin/analytics/orders-by-status",
            get(analytics::orders_by_status),
        )
        .route(
            "/admin/analytics/top-products",
            get(analytics::top_products),
        )
        .route("/admin/analytics/chart-data", get(analytics::chart_data))
        .route(
            "/admin/analytics/conversion-funnel",
            get(analytics::conversion_funnel),
        )
        .route(
            "/admin/analytics/customer-metrics",
            get(analytics::customer_metrics),
        )
        .route(
            "/admin/analytics/product-performance",
            get(analytics::product_performance),
        )
        .route("/admin/analytics/realtime", get(analytics::realtime))
        .route("/admin/analytics/forecast", get(analytics::forecast))
        .route(
            "/admin/analytics/revenue-chart",
            get(analytics::revenue_chart),
        )
        .route(
            "/admin/analytics/conversion-funnel-enhanced",
            get(analytics::conversion_funnel_enhanced),
        )
        .route(
            "/admin/analytics/refresh-views",
            post(analytics::refresh_views),
        )
        .route(
            "/admin/analytics/forecast/demand",
            get(analytics::forecast_demand),
        )
        .route(
            "/admin/analytics/forecast/low-stock",
            get(analytics::low_stock_forecasts),
        )
        // Admin Refunds
        .route("/admin/refunds/stats", get(refunds::refund_stats))
        .route(
            "/admin/refunds/order/{order_id}",
            get(refunds::refunds_by_order),
        )
        .route(
            "/admin/refunds",
            get(refunds::list_refunds).post(refunds::create_refund),
        )
        .route("/admin/refunds/{id}", get(refunds::get_refund))
        .route(
            "/admin/refunds/{id}/approve",
            patch(refunds::approve_refund),
        )
        .route("/admin/refunds/{id}/reject", patch(refunds::reject_refund))
        .route(
            "/admin/refunds/{id}/return-received",
            patch(refunds::mark_return_received),
        )
        .route(
            "/admin/refunds/{id}/process",
            post(refunds::process_refund).patch(refunds::process_refund_admin),
        )
        .route(
            "/admin/vendors/{id}/staff",
            post(admin_vendors::create_vendor_staff),
        )
        .route(
            "/admin/vendors/staff/{user_id}/reset-password",
            post(admin_vendors::reset_staff_password),
        )
        .route("/kitchen/stock", get(menu::kitchen_stock))
        // Admin Shipping Claims (insurance guarantee)
        .route(
            "/admin/claims",
            get(admin_claims::list_claims).post(admin_claims::create_claim),
        )
        .route("/admin/claims/{id}", get(admin_claims::get_claim))
        .route(
            "/admin/claims/{id}/resolve",
            post(admin_claims::resolve_claim),
        )
        .route(
            "/admin/orders/{order_id}/claims",
            get(admin_claims::claims_by_order),
        )
        // Admin Audit
        .route("/admin/audit", get(audit::list_audit))
        // System diagnostics (admin only)
        .route("/admin/stream", get(admin_stream::admin_stream))
        // List uses a query param (?surface=orders) — Axum cannot register
        // two wildcards at the same path position ({surface} vs {id} = boot panic).
        .route(
            "/admin/views",
            get(admin_views::list_views).post(admin_views::create_view),
        )
        .route(
            "/admin/views/{id}",
            patch(admin_views::update_view).delete(admin_views::delete_view),
        )
        .route("/admin/health/diagnostics", get(health::diagnostics))
        .route(
            "/admin/health/circuit-breakers",
            get(health::circuit_breaker_status),
        )
        // Admin Email Log
        .route("/admin/emails", get(admin_emails::list_emails))
        .route("/admin/emails/{id}", get(admin_emails::get_email))
        .route(
            "/admin/orders/{id}/emails",
            get(admin_emails::list_order_emails),
        )
        // Admin Blog
        .route(
            "/admin/blog",
            get(admin_blog_posts::list_blog_posts).post(admin_blog_posts::create_blog_post),
        )
        .route(
            "/admin/blog/{id}",
            get(admin_blog_posts::get_blog_post)
                .put(admin_blog_posts::update_blog_post)
                .delete(admin_blog_posts::delete_blog_post),
        )
        .route(
            "/admin/blog/{id}/publish",
            post(admin_blog_posts::publish_blog_post),
        )
        .route(
            "/admin/blog/{id}/schedule",
            post(admin_blog_posts::schedule_blog_post),
        )
        // Customer Reviews (auth required)
        .route("/reviews/{id}/helpful", post(reviews::mark_review_helpful))
        // Admin Reviews
        .route("/admin/reviews", get(reviews::list_all_reviews))
        .route("/admin/reviews/pending", get(reviews::list_pending_reviews))
        .route("/admin/reviews/stats", get(reviews::review_stats))
        .route("/admin/reviews/{id}/approve", put(reviews::approve_review))
        .route(
            "/admin/reviews/{id}/respond",
            post(reviews::admin_respond_to_review),
        )
        .route("/admin/reviews/{id}", delete(reviews::delete_review))
        // Admin Email Campaigns
        .route(
            "/admin/campaigns",
            get(admin_campaigns::list_campaigns).post(admin_campaigns::create_campaign),
        )
        .route(
            "/admin/campaigns/{id}",
            get(admin_campaigns::get_campaign)
                .put(admin_campaigns::update_campaign)
                .delete(admin_campaigns::delete_campaign),
        )
        .route(
            "/admin/campaigns/{id}/preview",
            post(admin_campaigns::preview_campaign),
        )
        .route(
            "/admin/campaigns/{id}/stats",
            get(admin_campaigns::campaign_stats),
        )
        // Admin Theme (G-STORE-01)
        .route(
            "/admin/theme",
            get(admin_theme::get_theme)
                .put(admin_theme::update_theme)
                .delete(admin_theme::reset_theme),
        )
        // Outbound merchant webhooks (G-PLATFORM-01)
        .route(
            "/admin/webhooks",
            get(admin_webhooks::list_endpoints).post(admin_webhooks::create_endpoint),
        )
        .route(
            "/admin/webhooks/{id}",
            patch(admin_webhooks::set_enabled).delete(admin_webhooks::delete_endpoint),
        )
        .route(
            "/admin/webhooks/{id}/rotate",
            post(admin_webhooks::rotate_secret),
        )
        .route(
            "/admin/webhooks/{id}/deliveries",
            get(admin_webhooks::list_deliveries),
        )
        .route(
            "/admin/webhooks/{id}/test",
            post(admin_webhooks::test_endpoint),
        )
        // Versioned public integration API (G-PLATFORM-01): API-key scoped
        .route("/public/products", get(public_api::list_products))
        .route("/public/orders", get(public_api::list_orders))
        .route("/public/orders/{id}", get(public_api::get_order))
        // Catalog feeds (G-CHANNELS: feed export)
        .route("/feeds/google-shopping.csv", get(feeds::google_shopping))
        .route("/oauth/token", post(integration_auth::oauth_token))
        .route("/marketplace/directory", get(integration_auth::directory))
        .route("/feeds/facebook-catalog.csv", get(feeds::facebook_catalog))
        // Content blocks (G-STORE-02 slice 1)
        .route("/pages/{page_key}", get(content_blocks::public_page))
        .route(
            "/admin/analytics/clickhouse/status",
            get(admin_clickhouse::status),
        )
        .route(
            "/admin/marketplace/apps",
            get(admin_marketplace::list_apps).post(admin_marketplace::create_app),
        )
        .route(
            "/admin/marketplace/apps/{id}",
            delete(admin_marketplace::delete_app),
        )
        .route(
            "/admin/marketplace/apps/{id}/rotate",
            post(admin_marketplace::rotate_secret),
        )
        // Keel landed-cost + compliance gate (K2/K4)
        .route("/admin/keel/quote", post(admin_keel::quote))
        .route("/admin/keel/variance", post(admin_keel::variance))
        .route("/admin/keel/compliance", post(admin_keel::compliance_check))
        .route("/admin/keel/matrix", post(admin_keel::matrix_upsert))
        .route("/admin/keel/matrix", get(admin_keel::matrix_list))
        .route("/admin/keel/quotes", get(admin_keel::list_quotes))
        .route("/admin/keel/pos", post(admin_keel::create_po))
        .route("/admin/keel/pos", get(admin_keel::list_pos))
        .route(
            "/admin/analytics/clickhouse/top-page-types",
            get(admin_clickhouse::top_page_types),
        )
        .route(
            "/admin/analytics/clickhouse/top-products",
            get(admin_clickhouse::top_products),
        )
        .route(
            "/admin/analytics/clickhouse/cohorts",
            get(admin_clickhouse::cohorts),
        )
        .route(
            "/admin/analytics/utm-attribution",
            get(analytics_enhanced::utm_attribution),
        )
        .route(
            "/admin/analytics/clickhouse/revenue-by-day",
            get(admin_clickhouse::revenue_by_day),
        )
        .route(
            "/admin/content-blocks",
            get(content_blocks::list_blocks).post(content_blocks::create_block),
        )
        .route(
            "/admin/content-blocks/{id}",
            patch(content_blocks::update_block).delete(content_blocks::delete_block),
        )
        .route(
            "/admin/campaigns/{id}/duplicate",
            post(admin_campaigns::duplicate_campaign),
        )
        .route(
            "/admin/campaigns/{id}/test",
            post(admin_campaigns::test_send_campaign),
        )
        .route(
            "/admin/campaigns/{id}/send",
            post(admin_campaigns::send_campaign),
        )
        .route(
            "/admin/campaigns/{id}/schedule",
            post(admin_campaigns::schedule_campaign).delete(admin_campaigns::cancel_schedule),
        )
        // Admin Promo Codes
        .route(
            "/admin/promo-codes",
            get(promo_codes::list_promo_codes).post(promo_codes::create_promo_code),
        )
        .route(
            "/admin/promo-codes/{id}",
            get(promo_codes::get_promo_code)
                .patch(promo_codes::update_promo_code)
                .delete(promo_codes::delete_promo_code),
        )
        // Admin Customer Groups + Tier Pricing
        .route(
            "/admin/groups",
            get(admin_pricing::list_groups).post(admin_pricing::create_group),
        )
        .route(
            "/admin/groups/{id}",
            patch(admin_pricing::update_group).delete(admin_pricing::delete_group),
        )
        .route(
            "/admin/groups/{id}/assign",
            post(admin_pricing::assign_to_group),
        )
        .route(
            "/admin/products/{id}/tiers",
            get(admin_pricing::list_tiers).post(admin_pricing::create_tier),
        )
        .route(
            "/admin/products/{id}/extras",
            get(admin_products::list_extras).post(admin_products::create_extra),
        )
        .route(
            "/admin/extras/{id}",
            delete(admin_products::deactivate_extra),
        )
        // Admin modifier groups (Wave E1)
        .route(
            "/admin/products/{id}/modifier-groups",
            get(admin_products::list_modifier_groups).post(admin_products::create_modifier_group),
        )
        .route(
            "/admin/modifier-groups/{id}",
            patch(admin_products::update_modifier_group)
                .delete(admin_products::deactivate_modifier_group),
        )
        .route(
            "/admin/modifier-groups/{id}/options",
            post(admin_products::create_modifier_option),
        )
        .route(
            "/admin/modifier-options/{id}",
            patch(admin_products::update_modifier_option)
                .delete(admin_products::deactivate_modifier_option),
        )
        // Vendor portal (Wave E5) — vendor-staff self-service, scoped
        // by the token's vendor_id; admins must address explicitly.
        .route(
            "/admin/vendor/mine",
            get(vendor_portal::my_vendor).patch(vendor_portal::update_my_vendor),
        )
        .route("/admin/vendor/statement", get(vendor_portal::statement))
        .route(
            "/admin/vendor/statement.csv",
            get(vendor_portal::statement_csv),
        )
        .route("/admin/vendor/analytics", get(vendor_portal::analytics))
        .route("/admin/vendor/products", get(vendor_portal::my_products))
        .route(
            "/admin/vendor/products/{id}",
            patch(vendor_portal::update_my_product),
        )
        .route(
            "/admin/vendor/variants/{id}",
            patch(vendor_portal::update_my_variant),
        )
        .route(
            "/admin/vendor/products/{id}/extras",
            get(vendor_portal::my_extras).post(vendor_portal::create_my_extra),
        )
        .route(
            "/admin/vendor/extras/{id}",
            delete(vendor_portal::deactivate_my_extra),
        )
        .route(
            "/admin/vendor/products/{id}/modifier-groups",
            get(vendor_portal::my_modifier_groups).post(vendor_portal::create_my_modifier_group),
        )
        .route(
            "/admin/vendor/modifier-groups/{id}/options",
            post(vendor_portal::create_my_modifier_option),
        )
        .route(
            "/admin/vendor/modifier-groups/{id}",
            delete(vendor_portal::deactivate_my_modifier_group),
        )
        .route(
            "/admin/vendor/modifier-options/{id}",
            delete(vendor_portal::deactivate_my_modifier_option),
        )
        .route("/admin/tiers/{id}", delete(admin_pricing::delete_tier))
        // Admin Tax Rates
        .route("/admin/tax-rates", get(tax::list_tax_rates))
        .route("/admin/tax-rates/{country_code}", put(tax::upsert_tax_rate))
        // Admin Feature Management
        .route("/admin/features", get(admin_features::list_features))
        .route(
            "/admin/features/{key}",
            put(admin_features::update_feature).delete(admin_features::reset_feature),
        )
        // Admin Worker Triggers (manual cycle runs for ops + e2e)
        .route(
            "/admin/workers/abandoned-cart/run",
            post(admin_workers::run_abandoned_cart_cycle),
        )
        .route(
            "/admin/abandoned-carts",
            get(admin_abandoned_carts::list_abandoned_carts),
        )
        .route(
            "/admin/abandoned-checkouts",
            get(admin_abandoned_checkouts::list_abandoned_checkouts),
        )
        // Dev Email Previews (flag-gated; renders every template with dummy data)
        .route(
            "/dev/email-previews",
            get(email_previews::list_email_previews),
        )
        // Admin Fraud Review
        .route("/admin/fraud/pending", get(admin_fraud::list_pending))
        .route(
            "/admin/fraud/{order_id}",
            get(admin_fraud::get_fraud_detail),
        )
        .route(
            "/admin/fraud/{order_id}/resolve",
            post(admin_fraud::resolve_fraud),
        )
        // Customer Loyalty (auth required)
        .route("/loyalty/balance", get(loyalty::get_balance))
        .route("/loyalty/history", get(loyalty::get_history))
        .route("/loyalty/redeem", post(loyalty_redeem::redeem_points))
        // Loyalty rewards catalog + vouchers (Wave F5)
        .route("/loyalty/rewards", get(loyalty::get_rewards))
        .route("/loyalty/rewards/{id}/claim", post(loyalty::claim_reward))
        .route("/loyalty/vouchers", get(loyalty::get_vouchers))
        // Stripe Payments (public — feature-gated by config)
        .route(
            "/payments/stripe/create-intent",
            post(stripe::create_intent),
        )
        .route(
            "/payments/stripe/create-allowance-intent",
            post(stripe::create_allowance_intent),
        )
        .route("/payments/stripe/webhook", post(stripe::webhook))
        .route(
            "/payments/stripe/status/{order_id}",
            get(stripe::payment_status),
        )
        // PayPal Payments (public — feature-gated by config)
        .route("/payments/paypal/create-order", post(paypal::create_order))
        .route("/payments/paypal/capture", post(paypal::capture_order))
        // Wallid Open Banking (public — feature-gated by config)
        .route("/wallid/create-payment", post(wallid::create_payment))
        .route("/wallid/webhook", post(wallid::webhook))
        .route("/wallid/status/{order_id}", get(wallid::payment_status))
        .route("/wallid/verify/{order_id}", post(wallid::verify_payment))
        // Affiliate Program (auth + admin)
        .route(
            "/affiliates/dashboard",
            get(affiliates::affiliate_dashboard),
        )
        .route(
            "/admin/affiliates",
            get(affiliates::list_affiliates).post(affiliates::create_affiliate),
        )
        .route(
            "/admin/affiliates/{id}",
            patch(affiliates::update_affiliate),
        )
        .route(
            "/admin/affiliates/{id}/referrals/{referral_id}",
            patch(affiliates::update_referral_status),
        )
        // ── SEO Infrastructure ─────────────────────────────────────
        // Admin: redirect management
        .route(
            "/admin/seo/redirects",
            get(seo::list_redirects).post(seo::create_redirect),
        )
        // ── Internal rollup (tenant billing KC-3; API-key scoped) ──
        .route(
            "/internal/rollup/monthly",
            get(internal_rollup::monthly_rollup),
        )
        .route(
            "/admin/seo/redirects/bulk",
            post(seo::bulk_insert_redirects),
        )
        .route(
            "/admin/seo/redirects/{id}",
            put(seo::update_redirect).delete(seo::delete_redirect),
        )
        // Admin: backlink management
        .route(
            "/admin/seo/backlinks",
            get(seo::list_backlinks).post(seo::create_backlink),
        )
        .route("/admin/seo/backlinks/stats", get(seo::backlink_stats))
        .route(
            "/admin/seo/backlinks/{id}",
            put(seo::update_backlink).delete(seo::delete_backlink),
        )
        // Admin: internal link management
        .route(
            "/admin/seo/internal-links",
            get(seo::list_internal_links).post(seo::create_internal_link),
        )
        .route(
            "/admin/seo/internal-links/{id}",
            delete(seo::delete_internal_link),
        )
        // Admin: glossary management
        .route(
            "/admin/seo/glossary",
            get(seo::list_glossary_all).post(seo::create_glossary_term),
        )
        .route(
            "/admin/seo/glossary/{id}",
            put(seo::update_glossary_term).delete(seo::delete_glossary_term),
        )
        // Public: internal links (for frontend to fetch related links)
        .route(
            "/seo/internal-links/{source_type}/{source_slug}",
            get(seo::get_links_for_source),
        )
        // Public: glossary
        .route("/seo/redirects", get(seo::public_redirects))
        .route("/seo/sitemap.xml", get(seo::sitemap_xml))
        .route("/seo/robots.txt", get(seo::robots_txt))
        .route("/admin/osint/domain", get(admin_osint::domain_recon))
        .route("/admin/osint/subdomains", get(admin_osint::subdomains))
        .route("/seo/glossary", get(seo::list_glossary_published))
        .route("/seo/glossary/{slug}", get(seo::get_glossary_term))
        // ── Customer Management ─────────────────────────────────────
        .route("/admin/customers", get(customers::list_customers))
        .route(
            "/admin/customers/{id}",
            get(customers::get_customer).patch(customers::update_customer_metadata),
        )
        .route(
            "/admin/customers/{id}/orders",
            get(customers::get_customer_orders),
        )
        // ── Stock Adjustments ───────────────────────────────────────
        .route(
            "/admin/inventory/adjustments",
            get(customers::list_stock_adjustments).post(customers::create_stock_adjustment),
        )
        // ── Alerting ────────────────────────────────────────────────
        .route(
            "/admin/alerts/rules",
            get(alerts::list_alert_rules).post(alerts::create_alert_rule),
        )
        .route(
            "/admin/alerts/rules/{id}",
            put(alerts::update_alert_rule).delete(alerts::delete_alert_rule),
        )
        .route("/admin/alerts/history", get(alerts::list_alert_history))
        // ── Export ───────────────────────────────────────────────────
        .route("/admin/export/products", get(export::export_products))
        .route("/admin/export/customers", get(export::export_customers))
        // ── Workflow Automation ─────────────────────────────────────
        .route(
            "/admin/workflows/rules",
            get(workflows::list_workflow_rules).post(workflows::create_workflow_rule),
        )
        .route(
            "/admin/workflows/rules/{id}",
            put(workflows::update_workflow_rule).delete(workflows::delete_workflow_rule),
        )
        .route(
            "/admin/workflows/executions",
            get(workflows::list_workflow_executions),
        )
        // ── Activity Feed (Real-Time) ───────────────────────────────
        .route("/admin/activity", get(activity::list_activity))
        .route("/admin/activity/recent", get(activity::recent_activity))
        .route(
            "/admin/activity/{entity_type}/{entity_id}",
            get(activity::list_entity_activity),
        )
        // ── Enhanced Analytics ────────────────────────────────────
        .route(
            "/admin/analytics/cohort",
            get(analytics_enhanced::cohort_analysis),
        )
        .route(
            "/admin/analytics/channels",
            get(analytics_enhanced::revenue_by_channel),
        )
        .route(
            "/admin/analytics/ltv",
            get(analytics_enhanced::ltv_distribution),
        )
        .route(
            "/admin/analytics/anomalies",
            get(analytics_enhanced::anomaly_detection),
        )
        .route(
            "/admin/analytics/revenue-forecast",
            get(analytics_enhanced::revenue_forecast),
        )
        .route(
            "/admin/analytics/acquisition",
            get(analytics_enhanced::acquisition),
        )
        .route("/admin/analytics/devices", get(analytics_enhanced::devices))
        .route(
            "/admin/analytics/attribution",
            get(analytics_enhanced::attribution),
        )
        .route(
            "/admin/analytics/inventory",
            get(analytics_enhanced::inventory),
        )
        .route(
            "/admin/analytics/fulfillment",
            get(analytics_enhanced::fulfillment),
        )
        .route(
            "/admin/analytics/shipping",
            get(analytics_enhanced::shipping),
        )
        .route("/admin/analytics/taxes", get(analytics_enhanced::taxes))
        .route("/admin/analytics/refunds", get(analytics_enhanced::refunds))
        .route("/admin/analytics/rfm", get(analytics_enhanced::rfm))
        .route(
            "/admin/analytics/predicted-ltv",
            get(analytics_enhanced::predicted_ltv),
        )
        // Admin-zone structural guard (fail-safe authorization for every
        // /admin/* route in this router; see `admin_zone_guard`).
        .layer(axum::middleware::from_fn_with_state(
            state,
            admin_zone_guard,
        ))
}

/// Delivery vertical routes: courier runs, locker sites, dispatch
/// (riders/zones/assignments), rider self-service. Empty unless the
/// `delivery` feature is enabled — commerce-only deployments compile
/// none of this and none of the `ops-*` machinery behind it.
#[cfg(feature = "delivery")]
fn delivery_routes() -> Router<AppState> {
    Router::new()
        // Admin Dispatch (food-ops: riders, zones, assignments)
        .route(
            "/admin/dispatch/riders",
            get(dispatch::list_riders).post(dispatch::create_rider),
        )
        .route(
            "/admin/dispatch/riders/{id}",
            get(dispatch::get_rider).patch(dispatch::toggle_rider_active),
        )
        .route(
            "/admin/dispatch/riders/{id}/status",
            patch(dispatch::set_rider_status),
        )
        .route(
            "/admin/dispatch/zones",
            get(dispatch::list_zones).post(dispatch::create_zone),
        )
        .route("/admin/dispatch/zones/{id}", delete(dispatch::delete_zone))
        .route(
            "/admin/dispatch/assignments",
            get(dispatch::list_assignments),
        )
        .route(
            "/admin/dispatch/assignments/{id}",
            get(dispatch::get_assignment).patch(dispatch::advance_assignment),
        )
        // Courier delivery runs (marketplace locker fulfilment)
        .route(
            "/courier/runs",
            post(courier::create_run).get(courier::list_runs),
        )
        .route("/courier/available", get(courier::available_orders))
        .route("/courier/runs/{id}", get(courier::get_run))
        .route("/courier/runs/{id}/start", post(courier::start_run))
        .route("/courier/runs/{id}/complete", post(courier::complete_run))
        .route("/courier/stops/{id}/collect", post(courier::collect_stop))
        .route("/courier/stops/{id}/drop", post(courier::drop_stop))
        .route("/admin/courier/runs", get(courier::admin_active_runs))
        .route(
            "/admin/courier/runs/{id}/optimize",
            post(courier::optimize_run),
        )
        .route(
            "/admin/locker-sites",
            get(courier::admin_locker_sites).post(courier::admin_create_locker_site),
        )
        // Public: active locker sites for the checkout dropdown
        .route("/locker-sites", get(courier::public_locker_sites))
        // Rider endpoints
        .route("/rider/me", get(rider::me))
        .route("/rider/location", post(rider::update_location))
        // Rider dispatch self-service (Wave R)
        .route("/courier/dispatch-offers", get(rider_dispatch::list_offers))
        .route(
            "/courier/dispatch-assignments/{id}/claim",
            post(rider_dispatch::claim),
        )
        .route(
            "/courier/dispatch-assignments/{id}/picked-up",
            post(rider_dispatch::picked_up),
        )
        .route(
            "/courier/dispatch-assignments/{id}/delivered",
            post(rider_dispatch::delivered),
        )
        .route("/rider/assignments", get(rider::list_my_assignments))
        .route(
            "/rider/assignments/{id}/accept",
            post(rider::accept_assignment),
        )
        .route(
            "/rider/assignments/{id}/pickup",
            post(rider::pickup_assignment),
        )
        .route(
            "/rider/assignments/{id}/deliver",
            post(rider::deliver_assignment),
        )
}

#[cfg(not(feature = "delivery"))]
fn delivery_routes() -> Router<AppState> {
    Router::new()
}

/// Trade-services routes; empty without the `service` feature.
#[cfg(feature = "service")]
fn service_routes() -> Router<AppState> {
    use axum::routing::{get, patch, post, put};
    Router::new()
        // Admin: resources + weekly hours
        .route(
            "/admin/service/resources",
            get(service::list_resources).post(service::create_resource),
        )
        .route(
            "/admin/service/resources/{id}/hours",
            put(service::set_hours),
        )
        // Admin: quotes
        .route("/admin/service/quotes", post(service::create_quote))
        .route("/admin/service/quotes/{id}/send", post(service::send_quote))
        .route(
            "/admin/service/quotes/{id}/accept",
            post(service::accept_quote),
        )
        // Admin: jobs
        .route("/admin/service/jobs", get(service::list_jobs))
        // Admin: billing hand-off
        .route(
            "/admin/service/jobs/{id}/payment-order",
            post(service::create_payment_order),
        )
        .route(
            "/admin/service/jobs/{id}/confirm-stage",
            post(service::confirm_stage),
        )
        // Public: derived availability + self-service booking
        .route("/service/resources/{id}/slots", get(service::get_slots))
        .route("/service/quotes/{id}/book", post(service::book_quote))
}

/// Trade-services routes: nothing mounts without the `service` feature.
#[cfg(not(feature = "service"))]
fn service_routes() -> Router<AppState> {
    Router::new()
}

/// Method router for `/realtime/ws`: the WebSocket upgrade when the
/// `realtime` feature is on, a 404 otherwise.
#[allow(clippy::unused_async)]
fn realtime_ws_route() -> axum::routing::MethodRouter<crate::state::AppState> {
    #[cfg(feature = "realtime")]
    {
        get(realtime::realtime_ws)
    }
    #[cfg(not(feature = "realtime"))]
    {
        async fn realtime_disabled() -> impl IntoResponse {
            ecom_core::CoreError::NotFound("realtime feature is not enabled in this build".into())
        }
        get(realtime_disabled)
    }
}

#[cfg(test)]
mod route_guard_tests {
    use super::is_admin_zone;

    #[test]
    fn admin_zone_paths_are_detected() {
        assert!(is_admin_zone("/admin"));
        assert!(is_admin_zone("/admin/products"));
        assert!(is_admin_zone("/admin/orders/123"));
    }

    #[test]
    fn non_admin_paths_pass_through() {
        assert!(!is_admin_zone("/products"));
        assert!(!is_admin_zone("/api/v1/products"));
        assert!(!is_admin_zone("/health"));
    }

    #[test]
    fn admin_prefixed_but_unrelated_paths_are_not_admin_zone() {
        // "/administrators" shares the prefix string but is not under
        // the admin route namespace ("/admin" or "/admin/...").
        assert!(!is_admin_zone("/administrators"));
    }
}
