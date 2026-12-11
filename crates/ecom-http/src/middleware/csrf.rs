use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use ecom_core::CoreError;

/// Paths that are exempt from CSRF validation (public endpoints).
const CSRF_EXEMPT_PATHS: &[&str] = &[
    "/api/v1/auth/register",
    "/api/v1/auth/login",
    "/api/v1/auth/refresh",
    "/api/v1/auth/forgot-password",
    "/api/v1/auth/reset-password",
    // MFA challenge completion authenticates via the pending-token in the
    // body (minted only after password verification), not cookies — same
    // trust model as /auth/login. Needed by the login-step UI which has no
    // CSRF token yet (no session exists).
    "/api/v1/auth/mfa/verify",
    // Staff first-login bootstrap: enrollment is authorized by the
    // pending-login token in the body (password already verified).
    "/api/v1/auth/mfa/totp/enroll",
    "/api/v1/auth/mfa/totp/confirm",
    // Email verification links arrive via GET/POST from an email link —
    // token-in-body authentication, not cookies.
    "/api/v1/auth/verify-email",
    // Email-change confirmation arrives from an email link (token in body).
    "/api/v1/auth/email-change/confirm",
    // NOTE: "/api/v1/orders" (prefix) is deliberately NOT here any more.
    // The prefix exemption + cookie-based attribution + automatic store
    // credit on order create allowed a cross-site forced order on a
    // logged-in victim. The guard below now tolerates cookieless (guest)
    // requests, so guests are unaffected while cookie-auth'd sessions must
    // present the double-submit header.
    "/api/v1/orders/validate",
    "/api/v1/orders/validate-prices",
    "/api/v1/orders/lookup",
    "/api/v1/orders/validate-promo",
    "/api/v1/checkout-sessions",
    "/api/v1/payments",
    "/api/v1/wire/notify",
    "/api/v1/revolut/payment/create",
    "/api/v1/revolut/payment/notify",
    "/api/v1/fena/payment/create",
    "/api/v1/fena/payment/verify",
    "/api/v1/fena/webhook",
    // NiftiPay hosted-checkout create/verify carry the order token in the
    // body/path (token-based auth, no ambient credentials); the webhook
    // arrives from an external provider, HMAC-signed. The ROUTES live in
    // the Kingston backend binary — these exemptions are consumed by the
    // shared csrf_guard applied there.
    "/api/v1/niftipay/payment/create",
    "/api/v1/niftipay/payment/verify",
    "/api/v1/niftipay/webhook",
    "/api/v1/gocardless/create",
    "/api/v1/gocardless/complete",
    "/api/v1/gocardless/ibp/create",
    "/api/v1/gocardless/ibp-complete",
    "/api/v1/gocardless/webhook",
    // Resend delivery events arrive from an external provider, signed via
    // Svix — no browser session exists.
    "/api/v1/resend/webhook",
    "/api/v1/wallid/create-payment",
    "/api/v1/wallid/webhook",
    "/api/v1/stripe/create-payment",
    "/api/v1/stripe/webhook",
    "/api/v1/paypal/create-order",
    "/api/v1/paypal/capture-order",
    "/api/v1/paypal/webhook",
    "/api/v1/bacs_dd/create",
    "/api/v1/bacs_dd/webhook",
    "/api/v1/contact",
    "/api/v1/gdpr/",
    // Public analytics beacons (track / consent) carry no
    // ambient-credential actions a cross-site request could ride —
    // forcing fake analytics events or a consent toggle onto a
    // logged-in victim is a non-issue, and beacon clients send
    // cookies same-origin without a CSRF token by design.
    "/api/v1/analytics/",
];

/// CSRF double-submit cookie guard middleware.
///
/// Validates that mutating requests (POST, PATCH, DELETE) include an
/// `X-CSRF-Token` header matching the `csrf_token` cookie value.
/// Public endpoints are exempt.
pub async fn csrf_guard(req: Request, next: Next) -> Result<Response, CoreError> {
    let method = req.method();
    if method == axum::http::Method::GET
        || method == axum::http::Method::HEAD
        || method == axum::http::Method::OPTIONS
    {
        return Ok(next.run(req).await);
    }

    let path = req.uri().path();
    if CSRF_EXEMPT_PATHS.iter().any(|p| path.starts_with(p)) {
        return Ok(next.run(req).await);
    }

    // Bearer token auth is inherently immune to CSRF because browsers do not
    // automatically attach Authorization headers (unlike cookies). Skip the
    // double-submit check for requests carrying a Bearer token.
    let has_bearer = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer "));

    if has_bearer {
        return Ok(next.run(req).await);
    }

    let csrf_cookie = req
        .headers()
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies
                .split(';')
                .find_map(|c| c.trim().strip_prefix("csrf_token="))
        });

    let csrf_header = req
        .headers()
        .get("X-CSRF-Token")
        .and_then(|v| v.to_str().ok());

    match (csrf_cookie, csrf_header) {
        (Some(cookie), Some(header))
            if constant_time_eq::constant_time_eq(cookie.as_bytes(), header.as_bytes()) =>
        {
            Ok(next.run(req).await)
        }
        // No CSRF cookie means no cookie-authenticated session — there are
        // no ambient credentials a cross-site request could ride. Guest
        // checkout (no login) legitimately lands here.
        (None, _) => Ok(next.run(req).await),
        _ => Err(CoreError::Unauthorized),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exempt_paths_is_non_empty() {
        assert!(
            !CSRF_EXEMPT_PATHS.is_empty(),
            "CSRF_EXEMPT_PATHS should not be empty"
        );
    }

    #[test]
    fn exempt_paths_contains_auth_register() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/auth/register"),
            "missing /api/v1/auth/register"
        );
    }

    #[test]
    fn exempt_paths_contains_auth_login() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/auth/login"),
            "missing /api/v1/auth/login"
        );
    }

    #[test]
    fn exempt_paths_contains_auth_refresh() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/auth/refresh"),
            "missing /api/v1/auth/refresh"
        );
    }

    #[test]
    fn orders_create_is_csrf_protected() {
        // Deliberately NOT exempt: cookie-authenticated order creation must
        // present the double-submit token (cross-site forced-order fix).
        assert!(
            !CSRF_EXEMPT_PATHS.contains(&"/api/v1/orders"),
            "/api/v1/orders must NOT be CSRF-exempt"
        );
    }

    #[test]
    fn exempt_paths_contains_orders_validate() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/orders/validate"),
            "missing /api/v1/orders/validate"
        );
    }

    #[test]
    fn exempt_paths_contains_orders_validate_prices() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/orders/validate-prices"),
            "missing /api/v1/orders/validate-prices"
        );
    }

    #[test]
    fn exempt_paths_contains_orders_lookup() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/orders/lookup"),
            "missing /api/v1/orders/lookup"
        );
    }

    #[test]
    fn exempt_paths_contains_payments() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/payments"),
            "missing /api/v1/payments"
        );
    }

    #[test]
    fn exempt_paths_contains_wire_notify() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/wire/notify"),
            "missing /api/v1/wire/notify"
        );
    }

    #[test]
    fn exempt_paths_contains_fena_payment_create() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/fena/payment/create"),
            "missing /api/v1/fena/payment/create"
        );
    }

    #[test]
    fn exempt_paths_contains_fena_webhook() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/fena/webhook"),
            "missing /api/v1/fena/webhook"
        );
    }

    #[test]
    fn exempt_paths_contains_contact() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/contact"),
            "missing /api/v1/contact"
        );
    }

    #[test]
    fn exempt_paths_contains_gdpr() {
        assert!(
            CSRF_EXEMPT_PATHS.contains(&"/api/v1/gdpr/"),
            "missing /api/v1/gdpr/"
        );
    }

    #[test]
    fn all_expected_paths_are_present() {
        let expected = [
            "/api/v1/auth/register",
            "/api/v1/auth/login",
            "/api/v1/auth/refresh",
            "/api/v1/auth/forgot-password",
            "/api/v1/auth/reset-password",
            // MFA challenge completion authenticates via the pending-token in the
            // body (minted only after password verification), not cookies — same
            // trust model as /auth/login. Needed by the login-step UI which has no
            // CSRF token yet (no session exists).
            "/api/v1/auth/mfa/verify",
            // Staff first-login bootstrap: enrollment is authorized by the
            // pending-login token in the body (password already verified).
            "/api/v1/auth/mfa/totp/enroll",
            "/api/v1/auth/mfa/totp/confirm",
            // Email verification links arrive via GET/POST from an email link —
            // token-in-body authentication, not cookies.
            "/api/v1/auth/verify-email",
            // Email-change confirmation arrives from an email link (token in body).
            "/api/v1/auth/email-change/confirm",
            "/api/v1/orders/validate",
            "/api/v1/orders/validate-prices",
            "/api/v1/orders/lookup",
            "/api/v1/checkout-sessions",
            "/api/v1/payments",
            "/api/v1/wire/notify",
            "/api/v1/revolut/payment/create",
            "/api/v1/revolut/payment/notify",
            "/api/v1/fena/payment/create",
            "/api/v1/fena/webhook",
            "/api/v1/gocardless/create",
            "/api/v1/gocardless/complete",
            "/api/v1/gocardless/ibp/create",
            "/api/v1/gocardless/ibp-complete",
            "/api/v1/gocardless/webhook",
            // Resend delivery events arrive from an external provider, signed via
            // Svix — no browser session exists.
            "/api/v1/resend/webhook",
            "/api/v1/contact",
            "/api/v1/gdpr/",
            "/api/v1/analytics/",
        ];
        for path in &expected {
            assert!(
                CSRF_EXEMPT_PATHS.contains(path),
                "CSRF_EXEMPT_PATHS is missing expected path: {path}"
            );
        }
    }

    #[test]
    fn orders_prefix_no_longer_blanket_exempt() {
        // The prefix exemption enabled cross-site forced orders on
        // cookie-authenticated victims; only exact token-gated subpaths
        // remain exempt.
        let path = "/api/v1/orders/123/details";
        let is_exempt = CSRF_EXEMPT_PATHS.iter().any(|p| path.starts_with(p));
        assert!(
            !is_exempt,
            "paths starting with /api/v1/orders must NOT be blanket-exempt"
        );
    }

    #[test]
    fn non_exempt_path_does_not_match() {
        let path = "/api/v1/users/profile";
        let is_exempt = CSRF_EXEMPT_PATHS.iter().any(|p| path.starts_with(p));
        assert!(!is_exempt, "/api/v1/users/profile should not be exempt");
    }
}
