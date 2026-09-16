//! Boot-DDL storm gate (schema-version hash gate).
//!
//! Every statement in [`apply_auth_schema_patches`] / [`apply_schema_patches`]
//! — even a no-op `CREATE TABLE IF NOT EXISTS` on an existing table — emits
//! `NOTIFY pgrst` on Supabase, and each notify makes `PostgREST` rebuild its
//! schema cache: ~16 heavyweight catalog queries shipping megabytes of
//! results DB → shared pooler → metered egress (the billing "Shared Pooler
//! Egress" line). The Data API has served zero data queries since June
//! (`kp_ecom` `docs/SUPABASE_42702_EGRESS_ANALYSIS.md` §6), so all of that
//! traffic is waste. Baseline forensics (2026-09-07): ≈860 reload-scans/day;
//! by 2026-09-15 the rate had tripled under free-tier restart cycling.
//!
//! The fix sanctioned by §8.3c of that doc: run the sweeps only when
//! something changed. The sweep statement arrays are hashed together with
//! the crate version and a per-sweep gate key; the hash is persisted in a
//! marker table and compared on the next boot. Unchanged boot → zero
//! statements → zero NOTIFYs. Changed binary/engine (deploy, pin bump) or
//! a fresh database → hash mismatch → full sweep, exactly the pre-gate
//! behavior.
//!
//! Safety contract:
//! * Fail-open everywhere — any marker-table error runs the sweeps.
//! * The hash covers the exact statement text, so ANY engine-side edit to
//!   the sweeps forces one re-run on next boot (self-healing preserved on
//!   every change; identical to today's behavior on that boot).
//! * `KP_FORCE_BOOT_DDL=1` bypasses the skip for ops (manual schema repair
//!   without a version bump).
//! * Fresh databases have no marker row → sweeps run → marker recorded only
//!   when the sweep completed with zero failures (partial sweeps re-run).

use sha2::{Digest, Sha256};

use crate::{AUTH_PATCH_STATEMENTS, SCHEMA_PATCH_STATEMENTS};

/// Marker table: one row per gated sweep. `fingerprint` is the SHA-256 of
/// the statement array + crate version; `applied_at` is when that sweep
/// last completed without failures.
const MARKER_TABLE_SQL: &str = r"
    CREATE TABLE IF NOT EXISTS public._ecom_db_ddl_gate (
        gate_key text PRIMARY KEY,
        fingerprint text NOT NULL,
        applied_at timestamptz NOT NULL DEFAULT now()
    )";

/// Compute the fingerprint for a statement array: SHA-256 over the crate
/// version, the gate key, and every statement (NUL-separated). Any change
/// to any statement, the gate key, or the engine version changes the hash.
fn fingerprint(gate_key: &str, crate_version: &str, statements: &[&str]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(gate_key.as_bytes());
    hasher.update(b"\x00");
    hasher.update(crate_version.as_bytes());
    hasher.update(b"\x00");
    for s in statements {
        hasher.update(s.as_bytes());
        hasher.update(b"\x00");
    }
    hex::encode(hasher.finalize())
}

/// Returns the stored fingerprint for `gate_key`, or `None` when absent or
/// unreadable (fail-open: the caller then runs the sweeps).
async fn stored_fingerprint(pool: &sqlx::PgPool, gate_key: &str) -> Option<String> {
    // Probe marker-table existence with a SELECT (no DDL). A no-op
    // `CREATE TABLE IF NOT EXISTS` still emits NOTIFY pgrst on Supabase —
    // the exact traffic this gate exists to eliminate — so the steady-state
    // boot path must be pure-read: 1 SELECT, 0 DDL, 0 NOTIFYs.
    let marker_exists: bool = match sqlx::query_scalar(
        "SELECT to_regclass('public._ecom_db_ddl_gate') IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, gate_key, "ddl gate: marker probe failed — sweeps will run");
            return None;
        }
    };
    if !marker_exists {
        // Fresh database (or first gated boot): create the marker table once.
        if let Err(e) = sqlx::query(MARKER_TABLE_SQL).execute(pool).await {
            tracing::warn!(error = %e, gate_key, "ddl gate: marker table ensure failed — sweeps will run");
            return None;
        }
    }
    match sqlx::query_scalar::<_, String>(
        "SELECT fingerprint FROM public._ecom_db_ddl_gate WHERE gate_key = $1",
    )
    .bind(gate_key)
    .fetch_optional(pool)
    .await
    {
        Ok(stored) => stored,
        Err(e) => {
            tracing::warn!(error = %e, gate_key, "ddl gate: marker read failed — sweeps will run");
            None
        }
    }
}

/// Record `fp` for `gate_key` after a fully-successful sweep. Failures here
/// are non-fatal: the worst case is one extra sweep on the next boot. The
/// marker table is ensured first (upsert path runs only after a sweep, so
/// one NOTIFY there is irrelevant).
async fn record(pool: &sqlx::PgPool, gate_key: &str, fp: &str) {
    if let Err(e) = sqlx::query(MARKER_TABLE_SQL).execute(pool).await {
        tracing::warn!(error = %e, gate_key, "ddl gate: marker table ensure failed");
        return;
    }
    if let Err(e) = sqlx::query(
        "INSERT INTO public._ecom_db_ddl_gate (gate_key, fingerprint, applied_at) \
         VALUES ($1, $2, now()) \
         ON CONFLICT (gate_key) DO UPDATE \
           SET fingerprint = EXCLUDED.fingerprint, applied_at = now()",
    )
    .bind(gate_key)
    .bind(fp)
    .execute(pool)
    .await
    {
        tracing::warn!(error = %e, gate_key, "ddl gate: could not record fingerprint");
    }
}
/// Ops bypass: `KP_FORCE_BOOT_DDL=1` forces the sweeps to run regardless of
/// the recorded fingerprint (manual schema repair without a version bump).
fn force_boot_ddl() -> bool {
    std::env::var("KP_FORCE_BOOT_DDL").ok().as_deref() == Some("1")
}

/// Decide whether a sweep can be skipped.
///
/// Skips when: the marker row exists with an identical fingerprint AND the
/// ops force flag is not set.
pub async fn gate_skippable(pool: &sqlx::PgPool, gate_key: &str, statements: &[&str]) -> bool {
    gate_skippable_inner(pool, gate_key, statements, force_boot_ddl()).await
}

/// Decide whether the auth sweep can be skipped (public for tests).
pub async fn auth_gate_skippable(pool: &sqlx::PgPool, force: bool) -> bool {
    gate_skippable_inner(pool, "auth_schema_patches", AUTH_PATCH_STATEMENTS, force).await
}

/// Decide whether the schema sweep can be skipped (public for tests).
#[allow(dead_code)]
pub async fn schema_gate_skippable(pool: &sqlx::PgPool, force: bool) -> bool {
    gate_skippable_inner(pool, "schema_patches", SCHEMA_PATCH_STATEMENTS, force).await
}

/// Decision core, parameterized for testability (no env access).
pub async fn gate_skippable_inner(
    pool: &sqlx::PgPool,
    gate_key: &str,
    statements: &[&str],
    force: bool,
) -> bool {
    let crate_version = env!("CARGO_PKG_VERSION");
    let fp = fingerprint(gate_key, crate_version, statements);

    if force {
        tracing::info!(
            gate_key,
            "ddl gate: force flag set — running sweeps unconditionally"
        );
        return false;
    }

    match stored_fingerprint(pool, gate_key).await {
        Some(stored) if stored == fp => {
            tracing::info!(
                gate_key,
                fingerprint = %fp,
                "ddl gate: sweep unchanged since last successful boot — skipping \
                 (prevents PostgREST schema-reload storm / metered egress)"
            );
            true
        }
        Some(stored) => {
            tracing::info!(
                gate_key,
                old = %stored,
                new = %fp,
                "ddl gate: sweep fingerprint changed — running sweeps"
            );
            false
        }
        None => {
            tracing::info!(
                gate_key,
                "ddl gate: no marker row (fresh database or first gate boot) — running sweeps"
            );
            false
        }
    }
}

/// Persist the fingerprint for `gate_key` (call after a zero-failure sweep).
pub async fn gate_record(pool: &sqlx::PgPool, gate_key: &str, statements: &[&str]) {
    let crate_version = env!("CARGO_PKG_VERSION");
    let fp = fingerprint(gate_key, crate_version, statements);
    record(pool, gate_key, &fp).await;
    crate::ddl_gate_status::set_last(gate_key, &fp);
}

/// Diagnostics handle for the last recorded gate decision per sweep.
pub mod ddl_gate_status {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    static LAST: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

    pub fn set_last(gate_key: &str, fingerprint: &str) {
        if let Ok(mut map) = LAST.lock() {
            map.insert(gate_key.to_string(), fingerprint.to_string());
        }
    }

    /// Snapshot of gate_key → last recorded fingerprint.
    pub fn snapshot() -> BTreeMap<String, String> {
        LAST.lock().map(|m| m.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_for_identical_input() {
        let a = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        let b = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        assert_eq!(a, b);
    }

    #[test]
    fn fingerprint_changes_on_statement_edit() {
        let a = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        let b = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int, name text)"],
        );
        assert_ne!(a, b);
    }

    #[test]
    fn fingerprint_changes_on_engine_version() {
        let a = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        let b = fingerprint(
            "schema",
            "1.2.4",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        assert_ne!(a, b);
    }

    #[test]
    fn fingerprint_changes_on_gate_key() {
        let a = fingerprint("auth", "1.2.3", &["CREATE TABLE IF NOT EXISTS t (id int)"]);
        let b = fingerprint(
            "schema",
            "1.2.3",
            &["CREATE TABLE IF NOT EXISTS t (id int)"],
        );
        assert_ne!(a, b);
    }

    #[test]
    fn fingerprint_changes_on_ordering() {
        let a = fingerprint("schema", "1.2.3", &["stmt_a", "stmt_b"]);
        let b = fingerprint("schema", "1.2.3", &["stmt_b", "stmt_a"]);
        assert_ne!(a, b);
    }
}
