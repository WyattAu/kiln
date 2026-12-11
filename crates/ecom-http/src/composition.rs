//! Composition safety for brand binaries merging their own routes.
//!
//! Axum panics at boot on duplicate paths - cryptic and late. The
//! `assert_no_route_collisions` guard turns that into a named, readable
//! failure with guidance, checked BEFORE the router is built.
//!
//! Convention: brand-local routes live under their own namespace
//! (`/api/v1/<brand>/*`) or on genuinely distinct paths. When the engine
//! later grows a path a brand claimed, this guard fails at the brand's
//! next build — not as a production boot panic.

/// Every path prefix the engine router may mount, now or in a release the
/// brand might bump to. Checked as prefix collisions, so `/analytics/track`
/// guards `/analytics/track/batch` too.
pub const ENGINE_API_PREFIXES: &[&str] = &[
    "/api/v1/auth",
    "/api/v1/account",
    "/api/v1/admin",
    "/api/v1/analytics",
    "/api/v1/batches",
    "/api/v1/blog",
    "/api/v1/claims",
    "/api/v1/courier",
    "/api/v1/customers",
    "/api/v1/consent",
    "/api/v1/dispatch",
    "/api/v1/gdpr",
    "/api/v1/health",
    "/api/v1/locker-sites",
    "/api/v1/menu",
    "/api/v1/niftipay",
    "/api/v1/notifications",
    "/api/v1/orders",
    "/api/v1/og",
    "/api/v1/payments",
    "/api/v1/products",
    "/api/v1/promo",
    "/api/v1/rider",
    "/api/v1/realtime",
    "/api/v1/reviews",
    "/api/v1/subscriptions",
    "/api/v1/wallet",
    "/api/v1/webhooks",
    "/api/v1/wishlist",
];

/// Assert brand-declared API paths don't collide with engine routes.
///
/// Call from the brand composition root BEFORE building the router (the
/// engine router construction stays untouched). Panics with a readable
/// report — the same failure axum would give later, but named and guided.
///
/// # Panics
///
/// When any brand path starts with (or is started by) an engine prefix.
#[allow(clippy::module_name_repetitions)]
pub fn assert_no_route_collisions(brand_paths: &[&str]) {
    let mut conflicts: Vec<String> = Vec::new();
    for brand in brand_paths {
        for engine in ENGINE_API_PREFIXES {
            let b = brand.trim_end_matches('/');
            let e = engine.trim_end_matches('/');
            if b == e || b.starts_with(&format!("{e}/")) || e.starts_with(&format!("{b}/")) {
                conflicts.push(format!("{brand} overlaps engine {engine}"));
            }
        }
    }
    assert!(
        conflicts.is_empty(),
        "brand routes collide with engine routes — move them under a brand namespace \
         (e.g. /api/v1/<brand>/…):\n{}",
        conflicts.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "collide with engine routes")]
    fn engine_prefix_overlap_panics() {
        // This is exactly the KP collision class (`/api/v1/analytics/track`):
        // the guard demands a brand namespace before it becomes a boot panic.
        assert_no_route_collisions(&["/api/v1/analytics/track"]);
    }

    #[test]
    #[should_panic(expected = "collide with engine routes")]
    fn engine_path_claimed_by_brand_panics() {
        assert_no_route_collisions(&["/api/v1/admin/my-thing"]);
    }

    #[test]
    fn distinct_brand_namespace_passes() {
        assert_no_route_collisions(&["/api/v1/kp/analytics/track", "/api/v1/kp/credit-email"]);
    }
}
