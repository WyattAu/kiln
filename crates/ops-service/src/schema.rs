//! Gated trade-services schema + CAS transitions.
//!
//! **Trade-service binaries only**: call [`apply_service_schema`] from a
//! brand whose `service_ops` feature gate is on. Commerce and food-ops
//! brands never invoke this — they carry neither the tables nor the
//! `btree_gist` extension. Every statement is idempotent
//! (`IF NOT EXISTS`), matching the engine's patch regime.
//!
//! Tenancy mirrors the food-ops-only tables (`rider_profiles`,
//! `dispatch_zones`): this DDL lives OUTSIDE the shared migration chain
//! and outside `apply_schema_patches`, so KP and Homebite databases
//! never grow service tables. The trade-service binary applies it at
//! boot after `run_migrations`, the same way a food-ops binary applies
//! the dispatch schema. Because nothing enters the chain, no
//! boot-patch twin is required (the `fresh_chain` convergence rule
//! only binds migrations that exist).
//!
//! Double-booking is made structurally impossible by an exclusion
//! constraint on `jobs` (`resource_id` equality && window overlap,
//! `btree_gist`-backed) rather than an app-layer check: two racers for
//! the same crew-window cannot both commit, whatever the code does.

use sqlx::postgres::PgPool;
use uuid::Uuid;

use crate::job::JobStatus;
use crate::quote::QuoteStatus;

/// Resource / billing-policy DDL: crews, working windows, holidays,
/// and the admin-chosen deposit policy.
const fn resource_statements() -> [&'static str; 6] {
    [
        // `btree_gist` backs the exclusion constraint's UUID equality
        // term; `pgcrypto` supplies `gen_random_uuid()` on PG < 13.
        "CREATE EXTENSION IF NOT EXISTS btree_gist",
        "CREATE EXTENSION IF NOT EXISTS pgcrypto",
        // ── Resources: the crews/individuals/vehicles that do work ──
        "CREATE TABLE IF NOT EXISTS resources (
            id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            name       TEXT NOT NULL,
            kind       TEXT NOT NULL DEFAULT 'crew'
                       CHECK (kind IN ('crew', 'individual', 'vehicle')),
            active     BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        // Admin-maintained working windows — the INPUT to availability.
        "CREATE TABLE IF NOT EXISTS resource_hours (
            id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            resource_id UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
            weekday     INT NOT NULL CHECK (weekday BETWEEN 0 AND 6),
            starts_at   TIME NOT NULL,
            ends_at     TIME NOT NULL,
            CHECK (starts_at < ends_at),
            UNIQUE (resource_id, weekday, starts_at)
        )",
        "CREATE TABLE IF NOT EXISTS resource_holidays (
            resource_id UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
            day         DATE NOT NULL,
            PRIMARY KEY (resource_id, day)
        )",
        // ── Billing policy: deposit-and-balance vs on-completion ────
        "CREATE TABLE IF NOT EXISTS billing_policies (
            id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            name        TEXT NOT NULL UNIQUE,
            terms       TEXT NOT NULL
                        CHECK (terms IN ('deposit_balance', 'on_completion')),
            deposit_pct NUMERIC(5,2) NOT NULL DEFAULT 0
                        CHECK (deposit_pct BETWEEN 0 AND 100)
        )",
    ]
}

/// Quote DDL: quotes, lines (labour needs no variant), immutable
/// revisions.
const fn quote_statements() -> [&'static str; 6] {
    [
        "CREATE TABLE IF NOT EXISTS quotes (
            id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            number       TEXT NOT NULL UNIQUE,
            user_id      UUID REFERENCES users(id),
            email        TEXT NOT NULL,
            site_address JSONB,
            status       TEXT NOT NULL DEFAULT 'draft'
                         CHECK (status IN ('draft', 'sent', 'accepted',
                                           'rejected', 'expired', 'superseded')),
            subtotal     NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (subtotal >= 0),
            tax_total    NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (tax_total >= 0),
            total        NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (total >= 0),
            valid_until  DATE,
            created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_quotes_email ON quotes (email)",
        "CREATE INDEX IF NOT EXISTS idx_quotes_status ON quotes (status)",
        // Labour lines carry no variant; material lines MAY reference the
        // catalogue. Never put labour into order_items — that table
        // requires a product_variant_id, and faking one for labour is the
        // synthetic-batch hack in disguise. tax_rate_id is recorded per
        // line now; tax computation lands with the invoice hand-off.
        "CREATE TABLE IF NOT EXISTS quote_lines (
            id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            quote_id           UUID NOT NULL REFERENCES quotes(id) ON DELETE CASCADE,
            kind               TEXT NOT NULL CHECK (kind IN ('labour', 'material')),
            product_variant_id UUID REFERENCES product_variants(id),
            tax_rate_id        UUID REFERENCES tax_rates(id),
            description        TEXT NOT NULL,
            quantity           NUMERIC(10,2) NOT NULL CHECK (quantity > 0),
            unit_price         NUMERIC(10,2) NOT NULL CHECK (unit_price >= 0),
            line_total         NUMERIC(10,2) NOT NULL CHECK (line_total >= 0)
        )",
        "CREATE INDEX IF NOT EXISTS idx_quote_lines_quote ON quote_lines (quote_id)",
        // A sent quote is never mutated — revisions are full snapshots.
        "CREATE TABLE IF NOT EXISTS quote_revisions (
            id       UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            quote_id UUID NOT NULL REFERENCES quotes(id) ON DELETE CASCADE,
            revision INT NOT NULL,
            snapshot JSONB NOT NULL,
            sent_at  TIMESTAMPTZ,
            UNIQUE (quote_id, revision)
        )",
    ]
}

/// Job DDL: the work-order table, its window-holding exclusion
/// constraint, and indexes.
const fn job_statements() -> [&'static str; 6] {
    [
        // The status CHECK set and `JobStatus::as_str` are kept in
        // lockstep by `status_strings_match_the_sql_check_set`.
        "CREATE TABLE IF NOT EXISTS jobs (
            id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            job_number           TEXT NOT NULL UNIQUE,
            quote_id             UUID REFERENCES quotes(id),
            user_id              UUID REFERENCES users(id),
            resource_id          UUID REFERENCES resources(id),
            status               TEXT NOT NULL DEFAULT 'accepted'
                                 CHECK (status IN ('accepted', 'scheduled',
                                                   'awaiting_materials',
                                                   'in_progress', 'completed',
                                                   'invoiced', 'closed',
                                                   'cancelled')),
            material_procurement TEXT NOT NULL DEFAULT 'at_booking'
                                 CHECK (material_procurement IN ('at_booking',
                                                                 'post_survey')),
            starts_at            TIMESTAMPTZ,
            ends_at              TIMESTAMPTZ,
            deposit_due          NUMERIC(10,2) NOT NULL DEFAULT 0
                                 CHECK (deposit_due >= 0),
            balance_due          NUMERIC(10,2) NOT NULL DEFAULT 0
                                 CHECK (balance_due >= 0),
            invoice_number       TEXT,
            status_changed_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
            created_at           TIMESTAMPTZ NOT NULL DEFAULT now(),
            CHECK (status NOT IN ('scheduled', 'awaiting_materials',
                                  'in_progress', 'completed')
                   OR (starts_at IS NOT NULL AND ends_at IS NOT NULL
                       AND starts_at < ends_at))
        )",
        // Window holding: scheduled / awaiting_materials / in_progress
        // jobs hold their crew's window (awaiting-materials jobs are
        // still committed to the slot); completed+ releases it.
        // Overlap is a DB error, not an app check. The DROP-then-ADD
        // pair keeps the constraint's definition upgradable in place.
        "ALTER TABLE jobs DROP CONSTRAINT IF EXISTS jobs_no_resource_overlap",
        "ALTER TABLE jobs ADD CONSTRAINT jobs_no_resource_overlap
            EXCLUDE USING gist (
                resource_id WITH =,
                tstzrange(starts_at, ends_at) WITH &&
            )
            WHERE (resource_id IS NOT NULL AND starts_at IS NOT NULL
                   AND status IN ('scheduled', 'awaiting_materials',
                                  'in_progress'))",
        "CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs (status)",
        "CREATE INDEX IF NOT EXISTS idx_jobs_user ON jobs (user_id)",
        "CREATE INDEX IF NOT EXISTS idx_jobs_resource_window
            ON jobs (resource_id, starts_at)",
    ]
}

/// Job-material DDL: goods pulled INTO a job's scope — distinct from
/// shop purchases, which stay ordinary orders.
const fn material_statements() -> [&'static str; 2] {
    [
        "CREATE TABLE IF NOT EXISTS job_materials (
            id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            job_id             UUID NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
            product_variant_id UUID NOT NULL REFERENCES product_variants(id),
            quantity           INT NOT NULL CHECK (quantity > 0),
            unit_price         NUMERIC(10,2) NOT NULL CHECK (unit_price >= 0),
            state              TEXT NOT NULL DEFAULT 'requested'
                               CHECK (state IN ('requested', 'ordered',
                                                'received', 'reserved',
                                                'installed', 'cancelled'))
        )",
        "CREATE INDEX IF NOT EXISTS idx_job_materials_job ON job_materials (job_id)",
    ]
}

/// Idempotent DDL for the trade-services plane. Returns the number of
/// statements that failed (0 = clean) — callers log, not crash, per
/// the engine's boot-time patch convention.
///
/// # Errors
///
/// Returns the first hard connection/extension failure as `Err`;
/// individual statement failures are counted.
pub async fn apply_service_schema(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let statements: [&[&str]; 4] = [
        &resource_statements(),
        &quote_statements(),
        &job_statements(),
        &material_statements(),
    ];

    let mut failures = 0usize;
    for section in statements {
        for statement in section {
            if let Err(e) = sqlx::query(statement).execute(pool).await {
                tracing::error!(
                    error = %e,
                    statement = %statement.get(..80).unwrap_or(statement),
                    "service schema statement failed"
                );
                failures += 1;
            }
        }
    }
    Ok(failures)
}

/// CAS-transition a quote into `to`: exactly one racing caller wins,
/// and losers get `Ok(false)` with zero rows affected.
///
/// Edges are encoded by [`QuoteStatus::predecessors`] — only
/// `draft → sent` and `sent → {accepted, rejected, expired, superseded}`
/// exist, so an accepted quote can never be retracted by a racing admin
/// action.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn transition_quote(
    pool: &PgPool,
    quote_id: Uuid,
    to: QuoteStatus,
) -> Result<bool, sqlx::Error> {
    let from = to.predecessors();
    if from.is_empty() {
        return Ok(false);
    }
    let from: Vec<&str> = from.iter().map(|s| s.as_str()).collect();
    let result = sqlx::query(
        "UPDATE quotes
            SET status = $2
          WHERE id = $1 AND status = ANY($3)",
    )
    .bind(quote_id)
    .bind(to.as_str())
    .bind(&from)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Whether `err` is the `jobs_no_resource_overlap` exclusion
/// constraint firing (Postgres `23P01`, `exclusion_violation`).
///
/// The booking INSERT maps this to a customer-facing "slot already
/// taken" response — it is the race-loser path when two customers
/// claim the same crew-window concurrently.
#[must_use]
pub fn is_double_booking_error(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("23P01"))
}

/// CAS-transition a job into `to`: exactly one racing caller wins, and
/// losers get `Ok(false)` with zero rows affected.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn transition_job(
    pool: &PgPool,
    job_id: Uuid,
    to: JobStatus,
) -> Result<bool, sqlx::Error> {
    let from = to.predecessors();
    if from.is_empty() {
        return Ok(false);
    }
    let from: Vec<&str> = from.iter().map(|s| s.as_str()).collect();
    let result = sqlx::query(
        "UPDATE jobs
            SET status = $2, status_changed_at = now()
          WHERE id = $1 AND status = ANY($3)",
    )
    .bind(job_id)
    .bind(to.as_str())
    .bind(&from)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}
