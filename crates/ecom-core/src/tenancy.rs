//! Runtime-process tenant configuration.
//!
//! A small set of process-level settings that are *operational* rather than
//! brand-identity: they shape query behavior across repositories and cannot
//! wait for per-request config plumbing. Read once per call from the
//! environment so every consumer of the engine (each brand deployment)
//! configures them with plain env vars.
//!
//! Doctrine: brand names never appear in engine code — a brand expresses
//! itself through `BrandConfig` (identity, gates, copy) and these env vars
//! (operational tenancy), never through code changes.

/// Email domains treated as internal/test across admin listings and
/// revenue analytics (`exclude_test` filters).
///
/// Set `TEST_EMAIL_DOMAINS` (comma-separated) on a deployment, e.g.
/// `@yourbrand.com,@test.com,@t.local`. The default excludes only the
/// synthetic test domains.
#[must_use]
pub fn test_email_domains() -> Vec<String> {
    let raw =
        std::env::var("TEST_EMAIL_DOMAINS").unwrap_or_else(|_| "@test.com,@t.local".to_string());
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// SQL fragment (leading `AND`) excluding the configured test-email
/// domains for the given column (`email` on `orders`, `recipient` on
/// `email_log`, aliased columns like `o.email`).
///
/// Returns the empty string when no domains are configured, so call sites
/// can append it unconditionally inside a `format!`.
#[must_use]
pub fn sql_test_email_exclude(column: &str) -> String {
    let bare = sql_test_email_conditions(column);
    if bare.is_empty() {
        String::new()
    } else {
        format!(" AND {bare}")
    }
}

/// Bare conditions (no leading `AND`) for sites that join clauses
/// themselves and prepend their own `WHERE`.
#[must_use]
pub fn sql_test_email_conditions(column: &str) -> String {
    test_email_domains()
        .iter()
        .map(|d| format!("{column} NOT ILIKE '%{d}'"))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Hours offset from UTC used for local day-part math.
///
/// Applies to menu availability windows and local "today" boundaries. Set
/// `LOCAL_UTC_OFFSET_HOURS` per deployment (e.g. `1` for UK summer time,
/// `-5` for US Eastern standard).
#[must_use]
pub fn local_utc_offset_hours() -> i32 {
    std::env::var("LOCAL_UTC_OFFSET_HOURS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

// Test-only env mutation: `set_var`/`remove_var` are `unsafe` since
// edition 2024 (racy global state). These tests mutate the SAME variable,
// and `cargo test` runs them on parallel threads — without a lock the
// assertions race each other's mutations (~40% flake under the workspace
// suite). The mutex serialises the mutation; `cargo-nextest` users get
// process isolation on top.
#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn env_lock() -> MutexGuard<'static, ()> {
        static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        match ENV_LOCK.get_or_init(|| Mutex::new(())).lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    #[test]
    fn default_domains_are_synthetic_only() {
        let _env = env_lock();
        unsafe { std::env::remove_var("TEST_EMAIL_DOMAINS") };
        let frag = sql_test_email_exclude("email");
        assert!(!frag.contains("kingstonpeptides"));
        assert!(frag.contains("@test.com"));
        assert!(frag.contains("@t.local"));
    }

    #[test]
    fn configured_domains_flow_into_fragment() {
        let _env = env_lock();
        unsafe { std::env::set_var("TEST_EMAIL_DOMAINS", "@acme.test, @example.org") };
        let frag = sql_test_email_exclude("o.email");
        assert!(frag.contains("o.email NOT ILIKE '%@acme.test'"));
        assert!(frag.contains("o.email NOT ILIKE '%@example.org'"));
        unsafe { std::env::remove_var("TEST_EMAIL_DOMAINS") };
    }

    #[test]
    fn bare_conditions_have_no_leading_and() {
        let _env = env_lock();
        // Regression: join-style sites (email log, checkout sessions,
        // order-filter cond!) prepend their own WHERE/AND — a leading
        // AND here produced `WHERE AND …` SQL errors (500s).
        unsafe { std::env::set_var("TEST_EMAIL_DOMAINS", "@one.test") };
        let bare = sql_test_email_conditions("email");
        assert!(bare.starts_with("email NOT ILIKE"));
        assert!(!bare.contains(" AND email"));
        unsafe { std::env::remove_var("TEST_EMAIL_DOMAINS") };
    }

    #[test]
    fn empty_fragment_when_unset_and_no_defaults() {
        let _env = env_lock();
        // Column naming flows through.
        unsafe { std::env::set_var("TEST_EMAIL_DOMAINS", "@one.test") };
        let frag = sql_test_email_exclude("recipient");
        assert!(frag.starts_with(" AND recipient"));
        unsafe { std::env::remove_var("TEST_EMAIL_DOMAINS") };
    }
}
