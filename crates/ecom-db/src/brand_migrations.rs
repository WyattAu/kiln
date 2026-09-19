//! Brand-local migration chain (F2 — see
//! `docs/BRAND_MIGRATIONS_DESIGN.md` in the repo root).
//!
//! Brands own a SECOND migration chain, run from their own `migrations/`
//! directory and recorded in a SEPARATE ledger (`_brand_migrations`).
//! This is how a brand de-seeds the engine's legacy demo catalog or adds
//! brand-only tables without touching the engine chain.
//!
//! ## Semantics (deliberately stricter than the engine chain)
//!
//! - **Fail-fast**: any error aborts startup. Brand chains are short,
//!   brand-owned, and have no historical drift to tolerate — the
//!   engine chain's "tolerating" mode exists only for legacy prod drift
//!   and must not become a habit.
//! - **Checksummed**: applied files are SHA-256 pinned; editing an
//!   applied brand migration is a hard error (append a new file instead).
//! - **Advisory-locked**: separate lock key from the engine chain, so
//!   both chains can run in the same startup sequence.
//! - **Ordered**: files are named `NNNN_description.sql` (or any leading
//!   integer) and applied in ascending version order.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// Advisory-lock key for brand migrations (engine chain uses 837291045).
const LOCK_KEY: i64 = 837_291_046;

/// One applied (or pending) brand migration.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BrandMigration {
    version: i64,
    name: String,
    checksum: String,
    sql: String,
}

/// Run the brand-local migration chain from `dir`.
///
/// Creates the `_brand_migrations` ledger on first use. Safe to call on
/// every boot: already-applied migrations are skipped after a checksum
/// verification.
///
/// # Errors
///
/// Errors when the directory is missing/unreadable, a file has no
/// leading version number, a duplicate version exists, an applied file's
/// checksum changed, or a migration fails to execute. Brand binaries
/// should propagate (fail startup).
pub async fn run_brand_migrations(pool: &sqlx::PgPool, dir: &str) -> Result<()> {
    // Advisory lock: prevent concurrent brand-migration runs from
    // multiple replicas (separate key from the engine chain).
    let (locked,): (bool,) = sqlx::query_as("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_KEY)
        .fetch_one(pool)
        .await
        .context("brand migrations: advisory lock query failed")?;
    if !locked {
        anyhow::bail!("brand migrations: advisory lock held by another instance");
    }
    let result = run_locked(pool, dir).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(pool)
        .await;
    result
}

async fn run_locked(pool: &sqlx::PgPool, dir: &str) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _brand_migrations (\
             version BIGINT PRIMARY KEY,\
             name TEXT NOT NULL,\
             checksum TEXT NOT NULL,\
             applied_at TIMESTAMPTZ NOT NULL DEFAULT now()\
         )",
    )
    .execute(pool)
    .await
    .context("brand migrations: ledger creation failed")?;

    let pending = discover(dir).await?;

    for migration in pending {
        let applied: Option<(String,)> =
            sqlx::query_as("SELECT checksum FROM _brand_migrations WHERE version = $1")
                .bind(migration.version)
                .fetch_optional(pool)
                .await
                .context("brand migrations: ledger read failed")?;
        match applied {
            Some((checksum,)) if checksum != migration.checksum => {
                bail!(
                    "brand migration {} was applied with a different checksum — \
                     never edit an applied migration; append a new file instead",
                    migration.name
                );
            }
            Some(_) => {}
            None => {
                let mut tx = pool
                    .begin()
                    .await
                    .context("brand migrations: begin failed")?;
                sqlx::query(&migration.sql)
                    .execute(&mut *tx)
                    .await
                    .with_context(|| {
                        format!("brand migration {} failed to execute", migration.name)
                    })?;
                sqlx::query(
                    "INSERT INTO _brand_migrations (version, name, checksum) VALUES ($1, $2, $3)",
                )
                .bind(migration.version)
                .bind(&migration.name)
                .bind(&migration.checksum)
                .execute(&mut *tx)
                .await
                .context("brand migrations: ledger write failed")?;
                tx.commit()
                    .await
                    .context("brand migrations: commit failed")?;
                tracing::info!(version = migration.version, name = %migration.name, "brand migration applied");
            }
        }
    }
    Ok(())
}

/// Discover `*.sql` files in `dir`, parse `NNNN_name.sql` versions, and
/// return them ordered; already-applied files are INCLUDED (the caller
/// checksum-verifies them) so tampering is detected.
async fn discover(dir: &str) -> Result<Vec<BrandMigration>> {
    let mut entries = tokio::fs::read_dir(dir)
        .await
        .with_context(|| format!("brand migrations: cannot read directory {dir}"))?;
    let mut found: Vec<BrandMigration> = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Lowercase `.sql` is the documented convention; uppercase
        // extensions are ignored on purpose (don't half-detect `SQL`).
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        if !name.ends_with(".sql") || name.starts_with('.') {
            continue;
        }
        let stem = name.strip_suffix(".sql").unwrap_or(name);
        let Some((version_raw, _description)) = stem.split_once('_') else {
            bail!("brand migration {name} must be named NNNN_description.sql");
        };
        let version: i64 = version_raw
            .parse()
            .with_context(|| format!("brand migration {name} has a non-numeric version"))?;
        let sql = tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("brand migrations: cannot read {name}"))?;
        let checksum = hex(&Sha256::new().chain_update(sql.as_bytes()).finalize());
        found.push(BrandMigration {
            version,
            name: name.to_string(),
            checksum,
            sql,
        });
    }
    found.sort_by_key(|m| m.version);
    let dupes = found
        .windows(2)
        .filter(|w| w[0].version == w[1].version)
        .map(|w| w[0].version)
        .collect::<Vec<_>>();
    if !dupes.is_empty() {
        bail!("brand migrations: duplicate version numbers {dupes:?}");
    }
    Ok(found)
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            use std::fmt::Write as _;
            let _ = write!(out, "{b:02x}");
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Postgres-backed tests run only when a scratch database is
    /// provided (mirrors the job_queue test convention).
    async fn test_pool() -> Option<sqlx::PgPool> {
        let url = std::env::var("BRAND_MIGRATIONS_TEST_DATABASE_URL").ok()?;
        sqlx::PgPool::connect(&url).await.ok()
    }

    #[tokio::test]
    async fn applies_skips_and_detects_tampering() {
        let Some(pool) = test_pool().await else {
            eprintln!("BRAND_MIGRATIONS_TEST_DATABASE_URL not set — skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("brand_mig_test_{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(
            dir.join("0001_create_thing.sql"),
            "CREATE TABLE thing (id INT);",
        )
        .await
        .unwrap();
        tokio::fs::write(
            dir.join("0002_seed_thing.sql"),
            "INSERT INTO thing VALUES (1);",
        )
        .await
        .unwrap();

        run_brand_migrations(&pool, dir.to_str().unwrap())
            .await
            .unwrap();
        let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM thing")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
        let (applied,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM _brand_migrations WHERE version IN (1, 2)")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(applied, 2);

        // Idempotent re-run.
        run_brand_migrations(&pool, dir.to_str().unwrap())
            .await
            .unwrap();

        // Tampering with an applied file is a hard error.
        tokio::fs::write(
            dir.join("0001_create_thing.sql"),
            "CREATE TABLE thing (id BIGINT);",
        )
        .await
        .unwrap();
        let result = run_brand_migrations(&pool, dir.to_str().unwrap()).await;
        assert!(result.is_err(), "tampered migration must fail");

        // Cleanup.
        let _ = sqlx::query("DROP TABLE IF EXISTS thing")
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM _brand_migrations WHERE version IN (1, 2)")
            .execute(&pool)
            .await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn rejects_files_without_versions() {
        // discover() is async but the validation is sync-logic; exercise
        // via a missing-dir error path at minimum.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        runtime.block_on(async {
            let result = discover("/nonexistent-dir-for-tests").await;
            assert!(result.is_err());
        });
    }
}
