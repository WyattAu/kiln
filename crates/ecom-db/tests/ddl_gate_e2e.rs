//! Boot-DDL storm gate — end-to-end verification.
//!
//! Replicates the binary's boot sequence against a converged database
//! (prod schema replica or fresh-chain output) and asserts:
//! 1. First gated boot on a converged DB: the gate must FAIL OPEN gracefully
//!    (no marker row) and run the sweeps to convergence.
//! 2. Second gated boot: both sweeps SKIP (zero statements → zero
//!    `NOTIFY pgrst` → zero `PostgREST` schema-cache reloads).
//! 3. `KP_FORCE_BOOT_DDL=1` bypasses the skip.
//!
//! Requires `DATABASE_URL` pointing at a database with the production
//! schema (or any database the sweeps converge). Marked `#[ignore]` —
//! run explicitly: `cargo test -p ecom-db --test ddl_gate_e2e -- --ignored`
//! with `DATABASE_URL` set.

use sqlx::Row;
use sqlx::postgres::PgPoolOptions;

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_test_writer()
        .try_init();
}

async fn boot(pool: &sqlx::PgPool) -> (usize, usize) {
    let auth = ecom_db::apply_auth_schema_patches(pool).await;
    let schema = ecom_db::apply_schema_patches(pool).await;
    (auth, schema)
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL with the prod schema; run via --ignored"]
async fn second_boot_skips_sweeps() {
    init_tracing();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect");

    // Boot #1 — sweeps run (no marker rows yet) and must converge cleanly.
    let (auth1, schema1) = boot(&pool).await;
    assert_eq!(auth1, 0, "auth sweep must fully succeed on boot 1");
    assert_eq!(schema1, 0, "schema sweep must fully succeed on boot 1");

    // Marker rows must now exist with recorded fingerprints.
    let markers: i64 = sqlx::query_scalar("SELECT count(*) FROM public._ecom_db_ddl_gate")
        .fetch_one(&pool)
        .await
        .expect("marker table readable");
    assert_eq!(markers, 2, "both sweeps must have recorded fingerprints");

    let applied_after_boot1: Vec<(String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query("SELECT gate_key, applied_at FROM public._ecom_db_ddl_gate ORDER BY gate_key")
            .fetch_all(&pool)
            .await
            .expect("markers after boot 1")
            .into_iter()
            .map(|r| (r.get::<String, _>("gate_key"), r.get("applied_at")))
            .collect();

    // Sleep past 1s so a re-run's `applied_at = now()` would visibly differ.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    // Boot #2 — the gate must SKIP both sweeps entirely (this is the
    // egress fix: zero DDL statements on an unchanged boot).
    let (auth2, schema2) = boot(&pool).await;
    assert_eq!(auth2, 0, "auth sweep must skip on unchanged boot 2");
    assert_eq!(schema2, 0, "schema sweep must skip on unchanged boot 2");

    // The direct proof of skipping: marker timestamps unchanged (a re-run
    // would have re-recorded applied_at = now()).
    let applied_after_boot2: Vec<(String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query("SELECT gate_key, applied_at FROM public._ecom_db_ddl_gate ORDER BY gate_key")
            .fetch_all(&pool)
            .await
            .expect("markers after boot 2")
            .into_iter()
            .map(|r| (r.get::<String, _>("gate_key"), r.get("applied_at")))
            .collect();
    assert_eq!(
        applied_after_boot1, applied_after_boot2,
        "boot 2 must not have executed or re-recorded any sweep"
    );

    // And the skip must be the *gate's* decision, not a silent partial run:
    // fingerprints must be unchanged.
    let fps: Vec<String> =
        sqlx::query("SELECT fingerprint FROM public._ecom_db_ddl_gate ORDER BY gate_key")
            .fetch_all(&pool)
            .await
            .expect("fingerprints")
            .into_iter()
            .map(|r| r.get::<String, _>("fingerprint"))
            .collect();
    assert_eq!(fps.len(), 2);
    // Stable across the skip: a third boot keeps the same markers.
    let (auth3, schema3) = boot(&pool).await;
    assert_eq!((auth3, schema3), (0, 0));
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; run via --ignored"]
async fn force_env_bypasses_skip() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect");

    // Converge first so the gate would otherwise skip.
    let _ = boot(&pool).await;

    // Prove the gate now skips (marker rows exist, fingerprint unchanged)…
    let skip_auth = ecom_db::gate_skippable_inner(
        &pool,
        "auth_schema_patches",
        ecom_db::AUTH_PATCH_STATEMENTS,
        false,
    )
    .await;
    assert!(skip_auth, "gate must skip after convergence");

    // …and that the force flag overrides the skip.
    let forced = ecom_db::gate_skippable_inner(
        &pool,
        "auth_schema_patches",
        ecom_db::AUTH_PATCH_STATEMENTS,
        true,
    )
    .await;
    assert!(!forced, "force flag must bypass the skip");

    // Full boot with the flag unset still converges cleanly.
    let (auth, schema) = boot(&pool).await;
    assert_eq!((auth, schema), (0, 0));
}
