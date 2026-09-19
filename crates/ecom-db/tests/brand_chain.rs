//! Brand-local migration chain convergence test (F2).
//!
//! Proves `run_brand_migrations` against a live database: applies a fresh
//! chain, is idempotent on re-run, detects tampering with applied files,
//! and converges when new files are appended.
//!
//! Mirrors the `fresh_chain` test's role for the BRAND chain: this is the
//! CI `brand-chain` job's core. Requires `DATABASE_URL` (any postgres;
//! the brand chain itself has no extension requirements). Marked
//! `#[ignore]` — the brand-chain CI job runs it via `--ignored`.

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; brand-chain CI runs it via --ignored"]
async fn brand_chain_applies_idempotent_tamper_aware() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = sqlx::PgPool::connect(&url)
        .await
        .expect("connect to database");

    // Distinct object names so reruns on a reused CI database start clean.
    let table = "brand_chain_thing";
    let ledger = "_brand_migrations";
    let _ = sqlx::query(&format!("DROP TABLE IF EXISTS {table}"))
        .execute(&pool)
        .await;
    let _ = sqlx::query(&format!("DELETE FROM {ledger} WHERE version IN (1, 2, 3)"))
        .execute(&pool)
        .await;

    let dir = std::env::temp_dir().join(format!("brand_chain_ci_{}", std::process::id()));
    let dir_str = dir.to_str().expect("tempdir path is utf8").to_string();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp migration dir");
    std::fs::write(
        dir.join("0001_create_thing.sql"),
        format!("CREATE TABLE {table} (id INT);"),
    )
    .expect("write migration 1");
    std::fs::write(
        dir.join("0002_seed_thing.sql"),
        format!("INSERT INTO {table} VALUES (1), (2);"),
    )
    .expect("write migration 2");

    // 1. Fresh apply: both files, ledger correct.
    ecom_db::run_brand_migrations(&pool, &dir_str)
        .await
        .expect("brand chain must apply cleanly on a fresh database");
    let (rows,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(&pool)
        .await
        .expect("query thing");
    assert_eq!(rows, 2, "seed migration must have run");
    let (applied,): (i64,) = sqlx::query_as(&format!(
        "SELECT count(*) FROM {ledger} WHERE version IN (1, 2)"
    ))
    .fetch_one(&pool)
    .await
    .expect("query ledger");
    assert_eq!(applied, 2, "both migrations recorded");

    // 2. Idempotent re-run.
    ecom_db::run_brand_migrations(&pool, &dir_str)
        .await
        .expect("re-run must be a no-op");
    let (rows,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(&pool)
        .await
        .expect("query thing after re-run");
    assert_eq!(rows, 2, "re-run must not re-seed");

    // 3. Tampering with an applied file is a hard error.
    std::fs::write(
        dir.join("0001_create_thing.sql"),
        format!("CREATE TABLE {table} (id BIGINT);"),
    )
    .expect("tamper migration 1");
    let result = ecom_db::run_brand_migrations(&pool, &dir_str).await;
    assert!(result.is_err(), "tampered applied migration must fail");

    // Restore + append a new file: converges (checksum verified, new file
    // applies).
    std::fs::write(
        dir.join("0001_create_thing.sql"),
        format!("CREATE TABLE {table} (id INT);"),
    )
    .expect("restore migration 1");
    std::fs::write(
        dir.join("0003_alter_thing.sql"),
        format!("ALTER TABLE {table} ADD COLUMN note TEXT;"),
    )
    .expect("write migration 3");
    ecom_db::run_brand_migrations(&pool, &dir_str)
        .await
        .expect("appending a new migration must converge");
    let (applied,): (i64,) = sqlx::query_as(&format!(
        "SELECT count(*) FROM {ledger} WHERE version IN (1, 2, 3)"
    ))
    .fetch_one(&pool)
    .await
    .expect("query ledger after append");
    assert_eq!(applied, 3, "all three migrations recorded");

    // Cleanup.
    let _ = sqlx::query(&format!("DROP TABLE IF EXISTS {table}"))
        .execute(&pool)
        .await;
    let _ = sqlx::query(&format!("DELETE FROM {ledger} WHERE version IN (1, 2, 3)"))
        .execute(&pool)
        .await;
    let _ = std::fs::remove_dir_all(&dir);
}
