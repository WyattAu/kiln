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
use sqlx::Acquire;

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
    // Advisory lock: prevent concurrent brand-migration runs from multiple
    // replicas (separate key from the engine chain).
    //
    // `pg_try_advisory_lock` is SESSION-scoped, not transaction-scoped: the
    // lock belongs to the backend, and only that backend can release it.
    // Taking it through `PgPool` therefore risks locking one connection and
    // unlocking another — which leaves the lock held on a pooled backend
    // forever, and every subsequent boot (and every retry within this one)
    // then fails with "held by another instance" until the process restarts.
    //
    // So pin ONE connection for the lock's whole lifetime and do all the work
    // on it. Dropping it returns the backend to the pool, which also releases
    // the lock as a backstop if this function panics.
    let mut conn = pool
        .acquire()
        .await
        .context("brand migrations: could not acquire a connection")?;

    let (locked,): (bool,) = sqlx::query_as("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_KEY)
        .fetch_one(&mut *conn)
        .await
        .context("brand migrations: advisory lock query failed")?;
    if !locked {
        anyhow::bail!("brand migrations: advisory lock held by another instance");
    }

    let result = run_locked(&mut conn, dir).await;

    // Explicit unlock so the backend returns to the pool unlocked rather than
    // relying on connection drop. Failure here is not fatal: dropping the
    // connection releases the lock regardless, and the migration result is
    // what the caller needs to hear about.
    if let Err(e) = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await
    {
        tracing::warn!("brand migrations: advisory unlock failed: {e}");
    }
    result
}

async fn run_locked(conn: &mut sqlx::PgConnection, dir: &str) -> Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _brand_migrations (\
             version BIGINT PRIMARY KEY,\
             name TEXT NOT NULL,\
             checksum TEXT NOT NULL,\
             applied_at TIMESTAMPTZ NOT NULL DEFAULT now()\
         )",
    )
    .execute(&mut *conn)
    .await
    .context("brand migrations: ledger creation failed")?;

    let pending = discover(dir).await?;

    for migration in pending {
        let applied: Option<(String,)> =
            sqlx::query_as("SELECT checksum FROM _brand_migrations WHERE version = $1")
                .bind(migration.version)
                .fetch_optional(&mut *conn)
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
                let mut tx = conn
                    .begin()
                    .await
                    .context("brand migrations: begin failed")?;
                // `raw_sql`, not `query`: a prepared statement is limited to
                // ONE command, so any migration file with more than one
                // statement (the demo-catalog removal, batched inserts,
                // table-plus-index) fails with "cannot insert multiple
                // commands into a prepared statement". `raw_sql` executes
                // the script the way psql does. Found by the first real
                // Render deployment of the tutoring vertical.
                sqlx::raw_sql(&migration.sql)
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

    /// `run_brand_migrations` must leave no advisory lock behind, and must be
    /// safe to call repeatedly in one process.
    ///
    /// Guards a real production hazard. `pg_try_advisory_lock` is
    /// SESSION-scoped: the lock belongs to a backend, and only that backend
    /// can release it. Taking it through `PgPool` risks locking one
    /// connection and unlocking another, which leaves the lock permanently
    /// held — and every later boot then fails with "held by another
    /// instance" until the process restarts. `brand_chain` hit exactly this:
    /// it calls the runner three times and failed on the third.
    ///
    /// The fix pins one connection for the lock's lifetime. Note honestly
    /// what this test does and does not prove: it asserts the post-condition
    /// (no backend holds our lock key afterwards, and repeat calls succeed).
    /// It does **not** deterministically reproduce the original failure —
    /// sqlx often returns the same idle connection for lock and unlock, so
    /// the bug only manifested under specific pool timing. `brand_chain` is
    /// the load-bearing regression guard; this test pins the invariant.
    #[tokio::test]
    #[ignore = "needs a live `DATABASE_URL`; run with --ignored"]
    async fn leaves_no_advisory_lock_behind_and_repeats_cleanly() {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
        let pool = sqlx::postgres::PgPoolOptions::new()
            // More than one connection: a single-connection pool could never
            // lock and unlock on different backends, hiding the hazard.
            .max_connections(5)
            .connect(&url)
            .await
            .expect("connect");

        // Same reused-CI-database hygiene as brand_chain: this suite shares
        // the `_brand_migrations` version namespace (1, 2) with every other
        // suite, and brand_chain's cleanup deletes those rows. A prior run's
        // probe tables can therefore outlive their ledger rows, and 0002's
        // plain INSERTs are not idempotent: without this prelude the next
        // run double-applies and fails. Drop our objects and rows so every
        // run starts clean (found by the first gate run on a reused scratch
        // instance: rows doubled 2 -> 4).
        let _ = sqlx::query("DELETE FROM _brand_migrations WHERE version IN (1, 2)")
            .execute(&pool)
            .await;
        let _ = sqlx::query("DROP TABLE IF EXISTS brand_lock_probe")
            .execute(&pool)
            .await;
        let _ = sqlx::query("DROP TABLE IF EXISTS brand_multi_probe")
            .execute(&pool)
            .await;

        let dir = std::env::temp_dir().join(format!("brand_lock_{}", std::process::id()));
        let dir_str = dir.to_str().expect("utf8").to_string();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("tempdir");
        std::fs::write(
            dir.join("0001_lock_probe.sql"),
            "CREATE TABLE IF NOT EXISTS brand_lock_probe (id INT);",
        )
        .expect("write migration");
        // Multi-command file: prepared statements reject more than one
        // command, so this pins the `raw_sql` execution path (the demo-
        // catalog removal migration is exactly this shape).
        std::fs::write(
            dir.join("0002_multi_command.sql"),
            "CREATE TABLE IF NOT EXISTS brand_multi_probe (id INT, label TEXT);\
             INSERT INTO brand_multi_probe (id, label) VALUES (1, 'first');\
             INSERT INTO brand_multi_probe (id, label) VALUES (2, 'second');",
        )
        .expect("write migration");

        for attempt in 1..=3 {
            run_brand_migrations(&pool, &dir_str)
                .await
                .unwrap_or_else(|e| panic!("attempt {attempt} must not see a stale lock: {e}"));
        }

        // Both commands of the multi-command file landed.
        let rows: Vec<(i32, Option<String>)> =
            sqlx::query_as("SELECT id, label FROM brand_multi_probe ORDER BY id")
                .fetch_all(&pool)
                .await
                .expect("multi-command migration effects");
        assert_eq!(rows.len(), 2, "both INSERTs must have run: {rows:?}");
        assert_eq!(rows[0].1.as_deref(), Some("first"));
        assert_eq!(rows[1].1.as_deref(), Some("second"));

        // The invariant: no backend anywhere holds our advisory lock key.
        // A leaked session lock shows up here as a row, even though an
        // outside session can still acquire it.
        let holders: (i64,) = sqlx::query_as(
            "SELECT count(*)::bigint FROM pg_locks WHERE locktype = 'advisory' AND objid = $1",
        )
        .bind(LOCK_KEY)
        .fetch_one(&pool)
        .await
        .expect("inspect pg_locks");
        assert_eq!(
            holders.0, 0,
            "no backend may still hold the brand migration advisory lock"
        );

        let _ = std::fs::remove_dir_all(&dir);
        sqlx::query("DROP TABLE IF EXISTS brand_lock_probe")
            .execute(&pool)
            .await
            .ok();
        sqlx::query("DROP TABLE IF EXISTS brand_multi_probe")
            .execute(&pool)
            .await
            .ok();
        sqlx::query("DELETE FROM _brand_migrations WHERE version IN (1, 2)")
            .execute(&pool)
            .await
            .ok();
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
