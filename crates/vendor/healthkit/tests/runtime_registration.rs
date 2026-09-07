//! Regression: `add_check` must be callable from within a tokio runtime.
//!
//! The readiness probes in ecom-http register checks during async boot; the
//! historical `tokio::sync::RwLock::blocking_write()` implementation panicked
//! with "Cannot block the current thread from within a runtime" and took the
//! whole server into a boot crash loop.

use healthkit::{HealthRegistry, HealthStatus};

#[tokio::test]
async fn add_check_inside_runtime_does_not_panic() {
    let registry = HealthRegistry::new();
    registry.add_check("database", || async { Ok(HealthStatus::Healthy) });
    registry.add_check("redis", || async { Ok(HealthStatus::Degraded) });

    let results = registry.check_all().await;
    assert_eq!(results.len(), 2);
    assert!(results.iter().any(|r| r.name == "database"));
}

#[tokio::test]
async fn check_all_reflects_registered_status() {
    let registry = HealthRegistry::new();
    registry.add_check("ok", || async { Ok(HealthStatus::Healthy) });
    registry.add_check("bad", || async {
        Err(healthkit::HealthCheckError::CheckFailed("down".into()))
    });

    let (overall, results) = registry
        .check_readiness()
        .await
        .expect("readiness should not error");
    assert_eq!(results.len(), 2);
    assert_eq!(overall, HealthStatus::Unhealthy);
}

#[test]
fn add_check_outside_runtime_still_works() {
    let registry = HealthRegistry::new();
    registry.add_check("sync-side", || async { Ok(HealthStatus::Healthy) });
    let results = tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(registry.check_all());
    assert_eq!(results.len(), 1);
}
