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

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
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
const fn job_statements() -> [&'static str; 11] {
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
        // Billing hand-off: each collection point gets its own engine
        // order (deposit and balance are separate confirm_payment
        // passes — per-order idempotency, no shared-enum churn).
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS deposit_order_id UUID REFERENCES orders(id)",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS balance_order_id UUID REFERENCES orders(id)",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS deposit_paid_at TIMESTAMPTZ",
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS balance_paid_at TIMESTAMPTZ",
        // Where the work happens: an address (carpentry) or a meeting
        // link (tutoring). Text by design — the verticals disagree on
        // structure, and nothing queries inside it.
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS location TEXT",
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
    let statements: [&[&str]; 5] = [
        &resource_statements(),
        &quote_statements(),
        &job_statements(),
        &material_statements(),
        &generalisation_statements(),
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

// ── Store queries (resources, hours, jobs, quotes) ──────────────────
//
// These back the ecom-http routes. They live HERE, not in ecom-db,
// because the tables are vertical-owned (see the tenancy note above) —
// ecom-db repos sit beside the engine migration chain, and these tables
// deliberately never join it.

/// A resource row.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct ResourceRow {
    /// Resource id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// `crew | individual | vehicle`.
    pub kind: String,
    /// Soft-active flag.
    pub active: bool,
}

/// One weekly working window for a resource.
#[derive(Debug, Clone, sqlx::FromRow, serde::Deserialize)]
pub struct ResourceHourRow {
    /// 0 = Sunday … 6 = Saturday (matches `strftime %w` semantics).
    pub weekday: i32,
    /// Local window start (the column is `TIME`; the caller localizes
    /// to UTC via the brand offset).
    pub starts_at: chrono::NaiveTime,
    /// Local window end.
    pub ends_at: chrono::NaiveTime,
}

/// Create a resource; returns its id.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn create_resource(pool: &PgPool, name: &str, kind: &str) -> Result<Uuid, sqlx::Error> {
    let id: (Uuid,) =
        sqlx::query_as("INSERT INTO resources (name, kind) VALUES ($1, $2) RETURNING id")
            .bind(name)
            .bind(kind)
            .fetch_one(pool)
            .await?;
    Ok(id.0)
}

/// List resources, newest first.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn list_resources(pool: &PgPool) -> Result<Vec<ResourceRow>, sqlx::Error> {
    sqlx::query_as::<_, ResourceRow>(
        "SELECT id, name, kind, active FROM resources ORDER BY created_at DESC",
    )
    .fetch_all(pool)
    .await
}

/// Replace a resource's weekly hours atomically (delete + insert in one
/// transaction).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn set_resource_hours(
    pool: &PgPool,
    resource_id: Uuid,
    hours: &[ResourceHourRow],
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM resource_hours WHERE resource_id = $1")
        .bind(resource_id)
        .execute(&mut *tx)
        .await?;
    for hour in hours {
        sqlx::query(
            "INSERT INTO resource_hours (resource_id, weekday, starts_at, ends_at)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(resource_id)
        .bind(hour.weekday)
        .bind(hour.starts_at)
        .bind(hour.ends_at)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Holiday dates for a resource within `[from, to]` (inclusive).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn resource_holidays(
    pool: &PgPool,
    resource_id: Uuid,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
) -> Result<Vec<chrono::NaiveDate>, sqlx::Error> {
    let rows: Vec<(chrono::NaiveDate,)> = sqlx::query_as(
        "SELECT day FROM resource_holidays
          WHERE resource_id = $1 AND day BETWEEN $2 AND $3 ORDER BY day",
    )
    .bind(resource_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(day,)| day).collect())
}

/// A resource's weekly hours.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn get_resource_hours(
    pool: &PgPool,
    resource_id: Uuid,
) -> Result<Vec<ResourceHourRow>, sqlx::Error> {
    sqlx::query_as::<_, ResourceHourRow>(
        "SELECT weekday, starts_at, ends_at FROM resource_hours
          WHERE resource_id = $1 ORDER BY weekday, starts_at",
    )
    .bind(resource_id)
    .fetch_all(pool)
    .await
}

/// Whether the resource exists and is active.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn resource_active(pool: &PgPool, resource_id: Uuid) -> Result<bool, sqlx::Error> {
    let row: Option<(bool,)> = sqlx::query_as("SELECT active FROM resources WHERE id = $1")
        .bind(resource_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some_and(|r| r.0))
}

/// Booked ranges for a resource overlapping `[from, to)` — scheduled,
/// awaiting-materials, or in-progress jobs only (completed+ releases
/// the window, mirroring the exclusion constraint's WHERE clause).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn booked_ranges(
    pool: &PgPool,
    resource_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<(DateTime<Utc>, DateTime<Utc>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT starts_at, ends_at FROM jobs
          WHERE resource_id = $1
            AND status IN ('scheduled', 'awaiting_materials', 'in_progress')
            AND starts_at < $3 AND ends_at > $2",
    )
    .bind(resource_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
}

/// Input for [`insert_scheduled_job`].
#[derive(Debug, Clone)]
pub struct NewScheduledJob {
    /// Human reference, e.g. `JOB-2026-000042` (caller-minted).
    pub job_number: String,
    /// Accepted quote, when booking flows from one.
    pub quote_id: Option<Uuid>,
    /// Customer.
    pub user_id: Option<Uuid>,
    /// Crew/individual/vehicle.
    pub resource_id: Uuid,
    /// Booked window.
    pub starts_at: DateTime<Utc>,
    /// Booked window.
    pub ends_at: DateTime<Utc>,
    /// Address or meeting link, free text.
    pub location: Option<String>,
}

/// Insert a job directly into `scheduled` — THE booking claim. On
/// success the caller owns the window; on overlap the exclusion
/// constraint fails with `23P01` (map via
/// [`is_double_booking_error`]).
///
/// # Errors
///
/// Propagates `sqlx::Error` (incl. `23P01` on double-booking).
pub async fn insert_scheduled_job(
    pool: &PgPool,
    job: &NewScheduledJob,
) -> Result<Uuid, sqlx::Error> {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO jobs (job_number, quote_id, user_id, resource_id,
                           status, starts_at, ends_at, location)
         VALUES ($1, $2, $3, $4, 'scheduled', $5, $6, $7)
         RETURNING id",
    )
    .bind(&job.job_number)
    .bind(job.quote_id)
    .bind(job.user_id)
    .bind(job.resource_id)
    .bind(job.starts_at)
    .bind(job.ends_at)
    .bind(&job.location)
    .fetch_one(pool)
    .await?;
    Ok(id.0)
}

/// A job row for admin listing.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct JobRow {
    /// Job id.
    pub id: Uuid,
    /// Human reference.
    pub job_number: String,
    /// `accepted | scheduled | …` (see the status CHECK set).
    pub status: String,
    /// Crew/individual/vehicle, once scheduled.
    pub resource_id: Option<Uuid>,
    /// Booked window start.
    pub starts_at: Option<DateTime<Utc>>,
    /// Booked window end.
    pub ends_at: Option<DateTime<Utc>>,
    /// Deposit due under the brand's billing policy.
    pub deposit_due: Decimal,
    /// Balance due on completion.
    pub balance_due: Decimal,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

/// Recent jobs, newest first.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn list_jobs(pool: &PgPool, limit: i64) -> Result<Vec<JobRow>, sqlx::Error> {
    sqlx::query_as::<_, JobRow>(
        "SELECT id, job_number, status, resource_id, starts_at, ends_at,
                deposit_due, balance_due, created_at
           FROM jobs ORDER BY created_at DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// One priced line to persist with a new quote.
#[derive(Debug, Clone)]
pub struct NewQuoteLine {
    /// `labour | material` (validated by the column CHECK).
    pub kind: String,
    /// Catalogue variant, material lines only.
    pub product_variant_id: Option<Uuid>,
    /// What the customer reads.
    pub description: String,
    /// Hours or count.
    pub quantity: Decimal,
    /// Per-unit price.
    pub unit_price: Decimal,
    /// Billed amount (already rounded by the caller's `Money` math).
    pub line_total: Decimal,
}

/// Input for [`insert_quote`].
#[derive(Debug, Clone)]
pub struct NewQuote {
    /// Human reference, e.g. `Q-2026-000123` (caller-minted).
    pub number: String,
    /// Customer, when registered.
    pub user_id: Option<Uuid>,
    /// Customer email (guest quotes allowed).
    pub email: String,
    /// Inclusive last-valid day.
    pub valid_until: Option<chrono::NaiveDate>,
    /// Net subtotal (caller-computed via [`crate::quote::quote_subtotal`]).
    pub subtotal: Decimal,
    /// Grand total (tax computation lands with the invoice hand-off, so
    /// this equals the subtotal today).
    pub total: Decimal,
}

/// Create a draft quote with lines in one transaction; returns the
/// quote id. Totals are computed by the CALLER from
/// [`crate::quote::quote_subtotal`] and passed in — this function does
/// no money math.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn insert_quote(
    pool: &PgPool,
    quote: &NewQuote,
    lines: &[NewQuoteLine],
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO quotes (number, user_id, email, valid_until, subtotal, total)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(&quote.number)
    .bind(quote.user_id)
    .bind(&quote.email)
    .bind(quote.valid_until)
    .bind(quote.subtotal)
    .bind(quote.total)
    .fetch_one(&mut *tx)
    .await?;
    for line in lines {
        sqlx::query(
            "INSERT INTO quote_lines (quote_id, kind, product_variant_id,
                                      description, quantity, unit_price, line_total)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(id.0)
        .bind(&line.kind)
        .bind(line.product_variant_id)
        .bind(&line.description)
        .bind(line.quantity)
        .bind(line.unit_price)
        .bind(line.line_total)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(id.0)
}

/// Snapshot a quote's lines into `quote_revisions` (written at send
/// time; a sent quote is never mutated).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn insert_quote_revision(
    pool: &PgPool,
    quote_id: Uuid,
    revision: i32,
    snapshot: serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO quote_revisions (quote_id, revision, snapshot, sent_at)
                 VALUES ($1, $2, $3, now())",
    )
    .bind(quote_id)
    .bind(revision)
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(())
}

/// A raw quote-line row (admin + snapshot rendering).
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct QuoteLineRow {
    /// Line id.
    pub id: Uuid,
    /// `labour | material`.
    pub kind: String,
    /// Catalogue variant, material lines only.
    pub product_variant_id: Option<Uuid>,
    /// What the customer reads.
    pub description: String,
    /// Hours or count.
    pub quantity: Decimal,
    /// Per-unit price.
    pub unit_price: Decimal,
    /// Billed amount (already rounded by the creator).
    pub line_total: Decimal,
}

/// A quote's lines, ordered by id.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn get_quote_lines(
    pool: &PgPool,
    quote_id: Uuid,
) -> Result<Vec<QuoteLineRow>, sqlx::Error> {
    sqlx::query_as::<_, QuoteLineRow>(
        "SELECT id, kind, product_variant_id, description, quantity,
                unit_price, line_total
           FROM quote_lines WHERE quote_id = $1 ORDER BY id",
    )
    .bind(quote_id)
    .fetch_all(pool)
    .await
}

/// A quote's current status string, or `None` when the quote does not
/// exist.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn quote_status(pool: &PgPool, quote_id: Uuid) -> Result<Option<String>, sqlx::Error> {
    let row: Option<(String,)> = sqlx::query_as("SELECT status FROM quotes WHERE id = $1")
        .bind(quote_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|r| r.0))
}

// ── Billing hand-off: job ↔ stage orders ────────────────────────────

/// The billing state of a job, as the admin confirm-stage flow sees it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobBillingRow {
    /// Job id.
    pub id: Uuid,
    /// Origin quote (has the customer email).
    pub quote_id: Option<Uuid>,
    /// Customer email — copied from the quote at stage-order creation.
    pub email: String,
    /// Job status (`scheduled`, `completed`, …).
    pub status: String,
    /// Deposit due under the brand's billing policy.
    pub deposit_due: Decimal,
    /// Balance due.
    pub balance_due: Decimal,
    /// The engine order carrying the deposit, once created.
    pub deposit_order_id: Option<Uuid>,
    /// The engine order carrying the balance, once created.
    pub balance_order_id: Option<Uuid>,
    /// When the deposit was confirmed, if it has been.
    pub deposit_paid_at: Option<DateTime<Utc>>,
    /// When the balance was confirmed, if it has been.
    pub balance_paid_at: Option<DateTime<Utc>>,
}

/// A job's billing row, joined with the quote's customer email.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn job_billing(
    pool: &PgPool,
    job_id: Uuid,
) -> Result<Option<JobBillingRow>, sqlx::Error> {
    sqlx::query_as::<_, JobBillingRow>(
        "SELECT j.id, j.quote_id, COALESCE(q.email, '') AS email, j.status,
                j.deposit_due, j.balance_due,
                j.deposit_order_id, j.balance_order_id,
                j.deposit_paid_at, j.balance_paid_at
           FROM jobs j LEFT JOIN quotes q ON q.id = j.quote_id
          WHERE j.id = $1",
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await
}

/// Create the engine order carrying one stage of a job's price, and
/// link it on the job.
///
/// The order is born `pending_payment` — any rail can settle it, and
/// `payment_pipeline::confirm_payment_allow_drift` is the
/// human-verified confirmation pass.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn create_job_stage_order(
    pool: &PgPool,
    job_id: Uuid,
    stage: crate::billing::BillingStage,
    order_number: &str,
    email: &str,
    amount: Decimal,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let order_id: (Uuid,) = sqlx::query_as(
        "INSERT INTO orders (order_number, email, subtotal, total, status, notes)
         VALUES ($1, $2, $3, $3, 'pending_payment', $4) RETURNING id",
    )
    .bind(order_number)
    .bind(email)
    .bind(amount)
    .bind(format!(
        "trade-services {} payment for job {job_id}",
        stage.as_str()
    ))
    .fetch_one(&mut *tx)
    .await?;
    let (column,) = match stage {
        crate::billing::BillingStage::Deposit => ("deposit_order_id",),
        crate::billing::BillingStage::Balance => ("balance_order_id",),
    };
    // Dynamic column is from a closed match — never user input.
    sqlx::query(&format!("UPDATE jobs SET {column} = $2 WHERE id = $1"))
        .bind(job_id)
        .bind(order_id.0)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(order_id.0)
}

/// Record a stage's confirmation (set by the admin confirm pass after
/// `confirm_payment_allow_drift` succeeds).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn mark_job_stage_paid(
    pool: &PgPool,
    job_id: Uuid,
    stage: crate::billing::BillingStage,
) -> Result<(), sqlx::Error> {
    let (column,) = match stage {
        crate::billing::BillingStage::Deposit => ("deposit_paid_at",),
        crate::billing::BillingStage::Balance => ("balance_paid_at",),
    };
    sqlx::query(&format!("UPDATE jobs SET {column} = now() WHERE id = $1"))
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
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

// ── Credential checks + class sessions (services generalization) ────

/// Credential DDL: vetting checks (tutoring DBS, carpentry gas-safe)
/// and capacity-based group sessions (tutoring classes).
const fn generalisation_statements() -> [&'static str; 4] {
    [
        "CREATE TABLE IF NOT EXISTS resource_checks (
            id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            resource_id  UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
            check_type   TEXT NOT NULL,
            completed_at TIMESTAMPTZ NOT NULL,
            expires_at   TIMESTAMPTZ,
            UNIQUE (resource_id, check_type)
        )",
        "CREATE INDEX IF NOT EXISTS idx_resource_checks_resource
            ON resource_checks (resource_id)",
        // Seats: UNIQUE(session, email) makes double-booking a student
        // a DB error; capacity is claimed under a session-row lock.
        "CREATE TABLE IF NOT EXISTS class_sessions (
            id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            resource_id UUID NOT NULL REFERENCES resources(id),
            job_id      UUID REFERENCES jobs(id),
            title       TEXT NOT NULL,
            starts_at   TIMESTAMPTZ NOT NULL,
            ends_at     TIMESTAMPTZ NOT NULL,
            capacity    INT NOT NULL CHECK (capacity > 0),
            status      TEXT NOT NULL DEFAULT 'scheduled'
                        CHECK (status IN ('scheduled', 'in_progress',
                                          'completed', 'cancelled')),
            created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS class_bookings (
            id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            session_id UUID NOT NULL REFERENCES class_sessions(id) ON DELETE CASCADE,
            user_id    UUID REFERENCES users(id),
            email      TEXT NOT NULL,
            status     TEXT NOT NULL DEFAULT 'booked'
                       CHECK (status IN ('booked', 'attended', 'cancelled')),
            booked_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (session_id, email)
        )",
    ]
}

/// A class session with its claimed seat count.
#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct ClassSessionRow {
    /// Session id.
    pub id: Uuid,
    /// Tutor/crew running it.
    pub resource_id: Uuid,
    /// The 1:1 job row claiming the tutor's window.
    pub job_id: Option<Uuid>,
    /// e.g. "GCSE Maths — Tuesdays".
    pub title: String,
    /// Window.
    pub starts_at: DateTime<Utc>,
    /// Window.
    pub ends_at: DateTime<Utc>,
    /// Seats.
    pub capacity: i32,
    /// `scheduled | in_progress | completed | cancelled`.
    pub status: String,
}

/// Create a class session AND claim the tutor's window atomically.
///
/// The session row, a `jobs` row (so the exclusion constraint protects
/// the tutor from 1:1 double-booking), and the link, in one
/// transaction.
///
/// # Errors
///
/// Propagates `sqlx::Error` (incl. `23P01` if the tutor is busy).
pub async fn create_class_session(
    pool: &PgPool,
    resource_id: Uuid,
    title: &str,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    capacity: i32,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let job_id: (Uuid,) = sqlx::query_as(
        "INSERT INTO jobs (job_number, resource_id, status, starts_at, ends_at)
         VALUES ($1, $2, 'scheduled', $3, $4) RETURNING id",
    )
    .bind(format!("CLASS-{}", Uuid::now_v7().simple()))
    .bind(resource_id)
    .bind(starts_at)
    .bind(ends_at)
    .fetch_one(&mut *tx)
    .await?;
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO class_sessions (resource_id, job_id, title, starts_at,
                                     ends_at, capacity)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(resource_id)
    .bind(job_id.0)
    .bind(title)
    .bind(starts_at)
    .bind(ends_at)
    .bind(capacity)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id.0)
}

/// Upcoming class sessions for a resource, ordered by start.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn list_class_sessions(
    pool: &PgPool,
    resource_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<Vec<ClassSessionRow>, sqlx::Error> {
    sqlx::query_as::<_, ClassSessionRow>(
        "SELECT id, resource_id, job_id, title, starts_at, ends_at,
                capacity, status
           FROM class_sessions
          WHERE resource_id = $1 AND starts_at >= $2 AND starts_at < $3
            AND status = 'scheduled'
          ORDER BY starts_at",
    )
    .bind(resource_id)
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
}

/// Claim a seat. Returns `Ok(false)` when the class is full — the
/// capacity check runs under the session-row lock inside the
/// transaction, so two racers cannot take the last seat.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn book_class_seat(
    pool: &PgPool,
    session_id: Uuid,
    user_id: Option<Uuid>,
    email: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let capacity: Option<(i32,)> = sqlx::query_as(
        "SELECT capacity FROM class_sessions
          WHERE id = $1 AND status = 'scheduled' FOR UPDATE",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await?;
    let (capacity,) = capacity.ok_or(sqlx::Error::RowNotFound)?;
    let (taken,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM class_bookings
          WHERE session_id = $1 AND status = 'booked'",
    )
    .bind(session_id)
    .fetch_one(&mut *tx)
    .await?;
    if taken >= i64::from(capacity) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO class_bookings (session_id, user_id, email)
         VALUES ($1, $2, $3)",
    )
    .bind(session_id)
    .bind(user_id)
    .bind(email)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Record a credential check for a resource (DBS, gas-safe, …).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn add_resource_check(
    pool: &PgPool,
    resource_id: Uuid,
    check_type: &str,
    completed_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO resource_checks (resource_id, check_type, completed_at, expires_at)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (resource_id, check_type)
         DO UPDATE SET completed_at = EXCLUDED.completed_at,
                       expires_at = EXCLUDED.expires_at
         RETURNING id",
    )
    .bind(resource_id)
    .bind(check_type)
    .bind(completed_at)
    .bind(expires_at)
    .fetch_one(pool)
    .await?;
    Ok(id.0)
}

/// Check types currently valid for a resource at `at`: completed, and
/// not expired.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn resource_valid_checks(
    pool: &PgPool,
    resource_id: Uuid,
    at: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_as(
        "SELECT check_type FROM resource_checks
          WHERE resource_id = $1 AND completed_at <= $2
            AND (expires_at IS NULL OR expires_at > $2)",
    )
    .bind(resource_id)
    .bind(at)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().map(|(t,)| t).collect())
}
