//! Database layer: connection pool, migrations, repositories.

#![allow(missing_docs)]

pub mod brand_migrations;
pub mod referral;
pub mod repositories;

pub use brand_migrations::run_brand_migrations;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use std::str::FromStr;
use std::time::Duration;

mod ddl_gate;
pub use ddl_gate::{ddl_gate_status, gate_skippable_inner, schema_gate_skippable};

/// Configuration for the database connection pool.
#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    /// Per-query `statement_timeout` applied on every pooled connection
    /// (milliseconds). A pathological query holds its connection AND its
    /// pool slot for at most this long — without it, one bad query can
    /// starve the pool and take the whole API down while the 15s acquire
    /// timeout expires fleet-wide. `0` disables the guard.
    pub statement_timeout_ms: u64,
    /// `idle_in_transaction_session_timeout` (milliseconds): a session
    /// sitting in an open transaction without activity is killed after
    /// this long — protects against leaked `BEGIN`s from crashed workers
    /// holding locks indefinitely. `0` disables the guard.
    pub idle_in_transaction_timeout_ms: u64,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections: 5,
            min_connections: 1,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 600,
            max_lifetime_secs: 1800,
            statement_timeout_ms: 15_000,
            idle_in_transaction_timeout_ms: 30_000,
        }
    }
}

/// Create a new `PostgreSQL` connection pool with configurable settings.
pub async fn create_pool(database_url: &str) -> Result<PgPool, sqlx::Error> {
    create_pool_with_config(database_url, &PoolConfig::default()).await
}

/// Create a new `PostgreSQL` connection pool with explicit configuration.
pub async fn create_pool_with_config(
    database_url: &str,
    config: &PoolConfig,
) -> Result<PgPool, sqlx::Error> {
    // Disable the per-connection prepared-statement cache: production runs
    // behind PgBouncer in transaction pooling mode, where a reused server
    // connection can retain a stale prepared statement under a recycled
    // name and execute unrelated SQL (observed: "syntax error at or near
    // '>='" while testing a connection on release). Capacity 0 makes sqlx
    // skip caching, which is the documented PgBouncer-compatible setting.
    // Note: in sqlx 0.8 this lives on PgConnectOptions, not PgPoolOptions.
    let connect_options = PgConnectOptions::from_str(database_url)?.statement_cache_capacity(0);

    let statement_timeout_ms = config.statement_timeout_ms;
    let idle_in_tx_ms = config.idle_in_transaction_timeout_ms;

    // Session-level SET guards are skipped on transaction-mode poolers
    // (port 6543 — Supavisor): SETs in after_connect collide with pooled
    // server sessions there ("prepared statement sqlx_s_1 already
    // exists", failing every connection), and they are advisory anyway
    // (the server connection outlives the session). Set
    // statement_timeout at the Supabase project level instead.
    let is_tx_pooler = connect_options.get_port() == 6543;
    let session_guards = (!is_tx_pooler).then_some((statement_timeout_ms, idle_in_tx_ms));

    PgPoolOptions::new()
        .max_connections(config.max_connections)
        .min_connections(config.min_connections)
        .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
        .idle_timeout(Duration::from_secs(config.idle_timeout_secs))
        .max_lifetime(Duration::from_secs(config.max_lifetime_secs))
        .after_connect(move |conn, _meta| {
            Box::pin(async move {
                // Two SEPARATE prepared SETs: multi-command strings are
                // rejected by the prepared path entirely ("cannot insert
                // multiple commands into a prepared statement"). On
                // session mode each pooled connection owns its server
                // session, so named statements never collide; tx-mode
                // (:6543) never reaches this (guards skipped above).
                if let Some((st_ms, _)) = session_guards {
                    sqlx::query(&format!("SET statement_timeout = {st_ms}"))
                        .execute(&mut *conn)
                        .await?;
                }
                if let Some((_, it_ms)) = session_guards
                    && it_ms > 0
                {
                    sqlx::query(&format!(
                        "SET idle_in_transaction_session_timeout = {it_ms}"
                    ))
                    .execute(&mut *conn)
                    .await?;
                }
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
}

/// Get pool statistics as JSON for health checks and monitoring.
///
/// Reports live values (not just configured maxima) so pool exhaustion and
/// connection pressure are visible to readiness probes and dashboards.
pub fn pool_stats(pool: &PgPool) -> serde_json::Value {
    let size = pool.size();
    let idle = u32::try_from(pool.num_idle()).unwrap_or(u32::MAX).min(size);
    let active = size - idle;
    let max = pool.options().get_max_connections();
    serde_json::json!({
        "max_connections": max,
        "size": size,
        "idle": idle,
        "active": active,
        "utilization": if max == 0 {
            0.0
        } else {
            f64::from(size) / f64::from(max)
        },
    })
}

/// Best-effort extension bootstrap so the migration chain can complete.
///
/// Several migrations require `pg_trgm` (trigram search fallback) and
/// `vector` (pgvector embeddings). Managed providers (Supabase, RDS)
/// ship the extension files but often require an explicit
/// `CREATE EXTENSION`; a vanilla postgres install lacks `vector`
/// entirely unless the `pgvector/pgvector` image (or package) is
/// installed. Without this
/// bootstrap the chain aborts at the first extension-dependent
/// migration (e.g. `1700000048`), silently skipping every later
/// migration and surfacing as runtime 500s.
///
/// Each `CREATE EXTENSION IF NOT EXISTS` is attempted independently and
/// failures are non-fatal: a WARN with the remediation is logged and the
/// chain is still attempted (deployments that never touch the affected
/// features keep working).
async fn bootstrap_extensions(pool: &PgPool) {
    for (extension, hint) in [
        ("pgcrypto", "usually built in; check contrib packages"),
        (
            "pg_trgm",
            "required for search fallbacks — install the contrib package",
        ),
        (
            "vector",
            "required from migration 1700000048 onward — use the pgvector/pgvector Docker image or install pgvector",
        ),
    ] {
        let result = sqlx::query(&format!("CREATE EXTENSION IF NOT EXISTS {extension}"))
            .execute(pool)
            .await;
        match result {
            Ok(_) => tracing::debug!(extension, "extension present"),
            Err(error) => tracing::warn!(
                extension,
                error = %error,
                hint,
                "CREATE EXTENSION failed — extension-dependent migrations will abort the chain"
            ),
        }
    }
}

/// Run all pending database migrations with an advisory lock.
///
/// Uses a `PostgreSQL` advisory lock (`pg_advisory_lock`) to prevent concurrent
/// migration runs when multiple instances start simultaneously. The lock is
/// held for the duration of the migration and released automatically on
/// connection close.
///
/// Handles known non-fatal errors gracefully:
/// - Checksum mismatch (duplicate timestamps in migration files)
/// - Lock timeout (concurrent deploy holding advisory lock)
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    // Acquire advisory lock to prevent concurrent migrations.
    // Lock key: arbitrary constant (837291045) chosen to avoid collisions.
    // Uses `try` variant so a second instance fails fast instead of blocking.
    let lock_result: Result<(bool,), sqlx::Error> =
        sqlx::query_as("SELECT pg_try_advisory_lock(837291045)")
            .fetch_one(pool)
            .await;

    match lock_result {
        Ok((locked,)) if locked => {
            tracing::info!("Migration advisory lock acquired");
        }
        Ok(_) => {
            tracing::warn!(
                "Migration advisory lock held by another instance — skipping migrations"
            );
            return Ok(());
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "Failed to acquire migration advisory lock — skipping migrations"
            );
            return Ok(());
        }
    }

    bootstrap_extensions(pool).await;

    let result = sqlx::migrate!("./migrations").run(pool).await;

    // Always release the advisory lock (though it auto-releases on conn close)
    let _: Result<(bool,), sqlx::Error> = sqlx::query_as("SELECT pg_advisory_unlock(837291045)")
        .fetch_one(pool)
        .await;

    match result {
        Ok(()) => {
            tracing::info!("Database migrations applied successfully");
            Ok(())
        }
        Err(e) => {
            let msg = e.to_string();
            // Tolerate ALL migration failures: the prod database has known
            // historical drift (migrations applied out of order via manual
            // psql + boot patches), and the chain contains ordering
            // dependencies (e.g. 1700000021 alters product_reviews which
            // is created by 1700000028) that fail on drifted databases.
            // The self-healing boot patches below guarantee schema
            // correctness regardless of the migration runner outcome.
            //
            // NOTE: sqlx aborts the chain at the FIRST failed migration, so
            // on a FRESH database every later migration is skipped too. When
            // the cause is a missing extension this is the difference between
            // a working deployment and runtime 500s — say so loudly, with the
            // applied count so a half-migrated fresh DB is obvious.
            if msg.contains("extension") {
                let applied: Result<(i64,), sqlx::Error> =
                    sqlx::query_as("SELECT count(*) FROM _sqlx_migrations")
                        .fetch_one(pool)
                        .await;
                let applied = applied.map_or(-1, |(n,)| n);
                tracing::error!(
                    error = %msg,
                    applied_migrations = applied,
                    "Migration chain aborted on a missing Postgres extension — every later \
                     migration was skipped. Install the extension (pgvector/pgvector image or \
                     contrib package) then re-run; do NOT rely on boot patches to back-fill a \
                     fresh database."
                );
            } else {
                tracing::warn!(
                    error = %msg,
                    "Migration issue -- tolerating (boot patches will ensure schema correctness)"
                );
            }
            Ok(())
        }
    }
}

/// Auth-schema ensure statements (exposed for the boot-DDL gate and the
/// ddl-gate integration tests).
pub const AUTH_PATCH_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS public.auth_sessions (\
            id uuid PRIMARY KEY,\
            user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,\
            family_id uuid NOT NULL,\
            created_at timestamptz NOT NULL DEFAULT now(),\
            expires_at timestamptz NOT NULL,\
            revoked_at timestamptz,\
            user_agent text,\
            ip text\
        )",
    "CREATE INDEX IF NOT EXISTS idx_auth_sessions_user \
            ON public.auth_sessions (user_id) WHERE revoked_at IS NULL",
    "CREATE INDEX IF NOT EXISTS idx_auth_sessions_family \
            ON public.auth_sessions (family_id)",
    "CREATE TABLE IF NOT EXISTS public.auth_refresh_uses (\
            family_id uuid NOT NULL,\
            jti uuid NOT NULL,\
            used_at timestamptz NOT NULL DEFAULT now(),\
            PRIMARY KEY (family_id, jti)\
        )",
    "CREATE TABLE IF NOT EXISTS public.auth_mfa_factors (\
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),\
            user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,\
            kind text NOT NULL CHECK (kind IN ('totp', 'webauthn', 'recovery', 'webauthn_challenge')),\
            payload text NOT NULL,\
            label text,\
            confirmed_at timestamptz,\
            grace_deadline timestamptz,\
            last_used_at timestamptz,\
            created_at timestamptz NOT NULL DEFAULT now()\
        )",
    "CREATE INDEX IF NOT EXISTS idx_auth_mfa_user \
            ON public.auth_mfa_factors (user_id) WHERE confirmed_at IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS public.auth_login_attempts (\
            user_id uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,\
            failed_count integer NOT NULL DEFAULT 0,\
            locked_until timestamptz,\
            updated_at timestamptz NOT NULL DEFAULT now()\
        )",
    "ALTER TABLE public.users ADD COLUMN IF NOT EXISTS email_verified_at timestamptz",
    // Registration issues role='customer'; databases whose migration
    // runner drifted before 1700000026 never gained the enum value.
    "ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'customer'",
    "CREATE TABLE IF NOT EXISTS public.creator_profiles (\
            user_id UUID PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,\
            status TEXT NOT NULL DEFAULT 'pending',\
            social_links JSONB NOT NULL DEFAULT '[]'::jsonb,\
            audience_size TEXT, niche TEXT, display_name TEXT,\
            reviewed_by UUID REFERENCES public.users(id),\
            reviewed_at TIMESTAMPTZ, review_note TEXT,\
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),\
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()\
        )",
    "DROP TABLE IF EXISTS public._creator_constraint_fix",
    "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS consent_age boolean NOT NULL DEFAULT false",
    "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS consent_research boolean NOT NULL DEFAULT false",
    "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS consent_terms boolean NOT NULL DEFAULT false",
    "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS consent_ads boolean NOT NULL DEFAULT false",
    "CREATE TABLE IF NOT EXISTS public.consent_receipts (            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),            user_id UUID REFERENCES public.users(id) ON DELETE SET NULL,            email TEXT,            consent_type TEXT NOT NULL,            granted BOOLEAN NOT NULL,            policy_version TEXT NOT NULL DEFAULT 'v1',            source TEXT NOT NULL DEFAULT 'cookie_banner',            ip_truncated TEXT,            user_agent TEXT,            created_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
    "CREATE TABLE IF NOT EXISTS public.customer_quant_scores (            user_id UUID PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,            churn_risk NUMERIC(4,3) NOT NULL DEFAULT 0,            next_purchase_days INTEGER,            segment TEXT NOT NULL DEFAULT 'new',            scored_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
    "CREATE TABLE IF NOT EXISTS public.admin_saved_views (\
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),\
            admin_user_id UUID NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,\
            surface TEXT NOT NULL,\
            name TEXT NOT NULL,\
            view_config JSONB NOT NULL DEFAULT '{}'::jsonb,\
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),\
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),\
            UNIQUE (admin_user_id, surface, name)\
        )",
    "CREATE TABLE IF NOT EXISTS public.order_idempotency (\
            key TEXT PRIMARY KEY,\
            response_json JSONB NOT NULL DEFAULT 'null'::jsonb,\
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()\
        )",
    // Boot-patch twin of 1790000244: long-lived databases whose migration
    // chain stalls create this table via the patch above, without the
    // fingerprint column the route's mismatch check now requires.
    "ALTER TABLE public.order_idempotency ADD COLUMN IF NOT EXISTS fingerprint TEXT",
    // Boot-patch twin of 1790000245: the paid-over record (cycle 8
    // iteration 2) must exist on long-lived databases too — the poller
    // writes it unconditionally on overpayment.
    "ALTER TABLE public.payments ADD COLUMN IF NOT EXISTS paid_over_smallest_units BIGINT",
    // Boot-patch twin of 1790000246: the allowance-funding marker
    // (cycle 10 iteration 3, FRAUD-POSTURE.md Tier 1 item 3) — the
    // daily aggregate cap counts rows where this is set. The partial
    // index rides along: CREATE INDEX has no IF NOT EXISTS on old
    // Postgres, but it does here, and the index is cheap (partial).
    "ALTER TABLE public.stripe_payments ADD COLUMN IF NOT EXISTS allowance_session_id TEXT",
    "CREATE INDEX IF NOT EXISTS idx_stripe_payments_allowance \
         ON public.stripe_payments (created_at) WHERE allowance_session_id IS NOT NULL",
    // Boot-patch twin of 1790000247: the day-key constraint (cycle 11
    // iteration 3). The trigger derives email|UTC-day for
    // allowance-marked rows; the unique partial index makes a second
    // same-day row unrepresentable (23505), which is what makes the
    // daily aggregate cap race-free at the schema layer.
    "ALTER TABLE public.stripe_payments ADD COLUMN IF NOT EXISTS allowance_day_key TEXT",
    "CREATE OR REPLACE FUNCTION public.stripe_allowance_day_key() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.allowance_session_id IS NOT NULL THEN \
                 NEW.allowance_day_key := (SELECT o.email || '|' || to_char(NEW.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM public.orders o WHERE o.id = NEW.order_id); \
             ELSE \
                 NEW.allowance_day_key := NULL; \
             END IF; \
             RETURN NEW; \
         END; \
         $$ LANGUAGE plpgsql",
    "DROP TRIGGER IF EXISTS stripe_allowance_day_key ON public.stripe_payments",
    "CREATE TRIGGER stripe_allowance_day_key BEFORE INSERT OR UPDATE OF allowance_session_id, order_id, created_at ON public.stripe_payments FOR EACH ROW EXECUTE FUNCTION public.stripe_allowance_day_key()",
    "CREATE UNIQUE INDEX IF NOT EXISTS uq_stripe_payments_allowance_day \
         ON public.stripe_payments (allowance_day_key) WHERE allowance_day_key IS NOT NULL",
    "CREATE TABLE IF NOT EXISTS public.store_credit_accounts (\
            user_id uuid PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,\
            balance decimal(10,2) NOT NULL DEFAULT 0 CHECK (balance >= 0),\
            updated_at timestamptz NOT NULL DEFAULT now()\
        )",
    "CREATE TABLE IF NOT EXISTS public.store_credit_transactions (\
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),\
            user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,\
            amount decimal(10,2) NOT NULL,\
            balance_after decimal(10,2) NOT NULL,\
            reason text NOT NULL,\
            order_id uuid REFERENCES public.orders(id),\
            refund_id uuid REFERENCES public.refunds(id),\
            note text,\
            created_at timestamptz NOT NULL DEFAULT now()\
        )",
    "CREATE INDEX IF NOT EXISTS idx_store_credit_tx_user ON public.store_credit_transactions (user_id, created_at DESC)",
    "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS credit_applied decimal(10,2) NOT NULL DEFAULT 0",
    "CREATE TABLE IF NOT EXISTS public.auth_email_changes (\
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),\
            user_id uuid NOT NULL REFERENCES public.users(id) ON DELETE CASCADE,\
            old_email text NOT NULL,\
            new_email text NOT NULL,\
            token_hash text NOT NULL UNIQUE,\
            expires_at timestamptz NOT NULL,\
            confirmed_at timestamptz,\
            created_at timestamptz NOT NULL DEFAULT now()\
        )",
    // Repair the kind CHECK on tables created before webauthn_challenge
    // existed (single-flight: drop then re-add; failures only warn).
    "ALTER TABLE public.auth_mfa_factors DROP CONSTRAINT IF EXISTS auth_mfa_factors_kind_check",
    "ALTER TABLE public.auth_mfa_factors ADD CONSTRAINT auth_mfa_factors_kind_check \
         CHECK (kind IN ('totp', 'webauthn', 'recovery', 'webauthn_challenge'))",
    "UPDATE public.api_keys SET is_active = false \
         WHERE key_hash LIKE '%-%' AND LENGTH(key_hash) = 36",
];

/// Apply emergency schema patches for columns that migration checksum
/// mismatches may have prevented from being created.
///
/// Idempotent auth-schema ensure (ecom-auth).
///
/// The sqlx migration runner aborts at the first historical checksum
/// mismatch on long-lived databases and `run_migrations` deliberately
/// tolerates that — which means NEW migrations after the drift point
/// never execute there. This patch guarantees the auth tables exist
/// regardless of migration-runner state. Mirrors migration
/// `1790000003_ecom_auth_core.sql`.
///
/// Returns the number of failed statements (0 = fully applied).
#[allow(clippy::too_many_lines)]
pub async fn apply_auth_schema_patches(pool: &PgPool) -> usize {
    const STATEMENTS: &[&str] = AUTH_PATCH_STATEMENTS;

    // Boot-DDL storm gate: on an unchanged binary/database, skip the sweep
    // entirely — every statement (even a no-op IF NOT EXISTS) emits NOTIFY
    // pgrst on Supabase, which triggers a PostgREST schema-cache reload
    // (megabytes of catalog egress through the metered pooler) per notify.
    // See docs/SUPABASE_42702_EGRESS_ANALYSIS.md §6/§8.3c in kp_ecom.
    if ddl_gate::gate_skippable(pool, "auth_schema_patches", STATEMENTS).await {
        return 0;
    }
    let mut failures = 0usize;
    for sql in STATEMENTS {
        if let Err(e) = sqlx::query(sql).execute(pool).await {
            tracing::warn!(error = %e, sql = %sql, "auth schema patch failed");
            failures += 1;
        }
    }
    if failures == 0 {
        ddl_gate::gate_record(pool, "auth_schema_patches", STATEMENTS).await;
        tracing::info!("auth schema patches applied");
    }
    failures
}

/// Schema-patch statements (exposed for the boot-DDL gate and the
/// ddl-gate integration tests).
pub const SCHEMA_PATCH_STATEMENTS: &[&str] = &[
        // pgcrypto for SHA-256 hashing in anonymization
        "CREATE EXTENSION IF NOT EXISTS pgcrypto",
        // user_id on orders -- from 1700000016_link_orders_to_users
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS user_id UUID REFERENCES users(id) ON DELETE SET NULL",
        "CREATE INDEX IF NOT EXISTS idx_orders_user_id ON orders(user_id)",
        // anonymized_at on orders -- from 1700000016_add_data_retention
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS anonymized_at TIMESTAMPTZ",
        // data_retention_expires_at on users -- from 1700000016_add_data_retention
        "ALTER TABLE users ADD COLUMN IF NOT EXISTS data_retention_expires_at TIMESTAMPTZ",
        // product_reviews table -- from 1700000016_create_reviews
        "CREATE TABLE IF NOT EXISTS product_reviews (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            product_id UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
            user_id UUID REFERENCES users(id) ON DELETE SET NULL,
            order_id UUID REFERENCES orders(id) ON DELETE SET NULL,
            rating INTEGER NOT NULL CHECK (rating >= 1 AND rating <= 5),
            title VARCHAR(255),
            body TEXT,
            is_verified BOOLEAN DEFAULT false,
            is_approved BOOLEAN DEFAULT false,
            created_at TIMESTAMPTZ DEFAULT NOW(),
            updated_at TIMESTAMPTZ DEFAULT NOW()
        )",
        // Self-healing for drifted databases whose migration chain aborted
        // at 1700000021 (prod): the enhanced-review columns never landed and
        // every review query 500s. Column parity with 1700000021.
        "ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS verified_purchase BOOLEAN DEFAULT false",
        "ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS helpful_count INTEGER DEFAULT 0",
        "ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS images JSONB DEFAULT '[]'::jsonb",
        "ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS response TEXT",
        "CREATE INDEX IF NOT EXISTS idx_reviews_product ON product_reviews(product_id)",
        "CREATE INDEX IF NOT EXISTS idx_reviews_approved ON product_reviews(is_approved) WHERE is_approved = true",
        // subscriptions tables -- from 1700000031
        // Use a catalog guard because this patch runs after partially applied
        // migrations and must be harmless when the enum already exists.
        "DO $$ BEGIN CREATE TYPE public.subscription_status AS ENUM ('active', 'paused', 'cancelled', 'expired', 'past_due'); EXCEPTION WHEN duplicate_object THEN NULL; END $$",
        "CREATE TABLE IF NOT EXISTS public.subscriptions (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            user_id UUID NOT NULL REFERENCES public.users(id),
            variant_id UUID NOT NULL REFERENCES public.product_variants(id),
            quantity INTEGER NOT NULL CHECK (quantity > 0),
            cadence_days INTEGER NOT NULL CHECK (cadence_days >= 7 AND cadence_days <= 365),
            status public.subscription_status NOT NULL DEFAULT 'active',
            price_locked DECIMAL(10, 2) NOT NULL,
            currency TEXT NOT NULL DEFAULT 'GBP',
            next_cycle_at TIMESTAMPTZ NOT NULL,
            paused_until TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            cancelled_at TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS subscriptions_next_cycle_idx ON public.subscriptions (next_cycle_at) WHERE status = 'active'",
        "CREATE TABLE IF NOT EXISTS public.subscription_cycles (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            subscription_id UUID NOT NULL REFERENCES public.subscriptions(id),
            cycle_number INTEGER NOT NULL,
            order_id UUID REFERENCES public.orders(id),
            invoice_sent_at TIMESTAMPTZ,
            paid_at TIMESTAMPTZ,
            failed_at TIMESTAMPTZ,
            retry_count INTEGER NOT NULL DEFAULT 0,
            UNIQUE (subscription_id, cycle_number)
        )",
        "CREATE INDEX IF NOT EXISTS idx_subscription_cycles_subscription ON public.subscription_cycles (subscription_id)",
        // blog_posts table -- from 1700000032
        "CREATE TABLE IF NOT EXISTS public.blog_posts (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            slug TEXT UNIQUE NOT NULL,
            title TEXT NOT NULL,
            excerpt TEXT,
            body_md TEXT NOT NULL,
            body_html TEXT NOT NULL,
            author_id UUID REFERENCES public.users(id),
            tags TEXT[] DEFAULT '{}',
            cover_image_url TEXT,
            og_image_url TEXT,
            meta_description TEXT,
            canonical_url TEXT,
            robots_index BOOLEAN DEFAULT TRUE,
            status TEXT NOT NULL DEFAULT 'draft',
            published_at TIMESTAMPTZ,
            scheduled_for TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS blog_posts_published_idx ON public.blog_posts (published_at DESC) WHERE status = 'published'",
        "CREATE INDEX IF NOT EXISTS blog_posts_slug_idx ON public.blog_posts (slug)",
        "CREATE INDEX IF NOT EXISTS blog_posts_tags_idx ON public.blog_posts USING GIN (tags)",
        // notification_queue table -- from 1700000009. Shape mirrors the
        // migration exactly (type/recipient/subject/body/attempts): the
        // historic fossil shape here (job_type/payload/retry_count) once
        // created the table BEFORE the chain reached 1700000009, whose
        // CREATE IF NOT EXISTS then no-op'd — leaving prod with a table
        // the outbox writer/reader cannot use (every durable insert and
        // every sweep failed with `column "type" does not exist`, emails
        // limping along on the in-process channel only).
        "CREATE TABLE IF NOT EXISTS notification_queue (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            type TEXT NOT NULL,
            recipient TEXT NOT NULL,
            subject TEXT NOT NULL,
            body TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            attempts INTEGER NOT NULL DEFAULT 0,
            last_attempt_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_notifications_status ON notification_queue (status)",
        // Healing for databases where the fossil shape already exists
        // (patch-created table shadowed the migration): add the real
        // columns AND drop the fossil ones — fossil `job_type` is NOT
        // NULL, so keeping it breaks every writer INSERT that omits it
        // (found live: 484 outbox insert failures in one bench run).
        // Fossil rows (job_type/payload) have no email payload to
        // recover — they are removed with their columns.
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS type TEXT",
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS recipient TEXT",
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS subject TEXT",
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS body TEXT",
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS attempts INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE notification_queue ADD COLUMN IF NOT EXISTS last_attempt_at TIMESTAMPTZ",
        "DELETE FROM notification_queue WHERE type IS NULL",
        "ALTER TABLE notification_queue DROP COLUMN IF EXISTS job_type",
        "ALTER TABLE notification_queue DROP COLUMN IF EXISTS payload",
        "ALTER TABLE notification_queue DROP COLUMN IF EXISTS retry_count",
        "ALTER TABLE notification_queue DROP COLUMN IF EXISTS updated_at",
        // domain_events table (transactional outbox) -- from 1790000019.
        // Order/payment claims write events atomically with the state
        // change; the event publisher relays them to the realtime hub.
// Fresh-DB healing (round 8): promo_codes.target_sku (1750000000) —
        // selected by the order-by-token read model.
        "ALTER TABLE promo_codes ADD COLUMN IF NOT EXISTS target_sku TEXT",
// Fresh-DB healing (round 7, final orders column): abandoned-cart
        // promo linkage (the abandoned-cart worker's reminder offers).
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS abandoned_cart_promo_code_id UUID",
// Fresh-DB healing (round 6): wire_payment_reported_at — selected by
        // the OrderRow read model.
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS wire_payment_reported_at TIMESTAMPTZ",
// Fresh-DB healing (round 5, final): inventory_movements ledger
        // (1760000001) — the FIFO reservation writes a ledger row per batch.
        "CREATE TABLE IF NOT EXISTS inventory_movements (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            product_variant_id UUID NOT NULL REFERENCES product_variants(id),
            batch_id UUID REFERENCES batches(id),
            movement_type TEXT NOT NULL,
            quantity_delta INTEGER NOT NULL,
            quantity_before INTEGER,
            quantity_after INTEGER,
            unit_cost NUMERIC,
            source_type TEXT,
            source_id TEXT,
            reason TEXT,
            actor_id UUID,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
// Fresh-DB healing (round 4): batches soft-delete (1700000053) —
        // the FIFO stock reservation filters on it.
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMPTZ NULL",
// Fresh-DB healing (round 3, final): locale (1700000061) and the
        // analytics-foundation tables (1760000001) that the order-creation
        // transaction and status trigger write into.
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS locale VARCHAR(8) NOT NULL DEFAULT 'en'",
        "CREATE TABLE IF NOT EXISTS order_attribution (
            order_id UUID PRIMARY KEY REFERENCES orders(id) ON DELETE CASCADE,
            visitor_id TEXT,
            client_session_id UUID,
            customer_id UUID,
            email_key TEXT,
            first_touch_channel TEXT,
            last_touch_channel TEXT,
            last_non_direct_channel TEXT,
            first_touch_campaign_id TEXT,
            last_touch_campaign_id TEXT,
            last_non_direct_campaign_id TEXT,
            touchpoint_count INTEGER NOT NULL DEFAULT 0,
            touchpoints JSONB NOT NULL DEFAULT '[]'::jsonb,
            captured_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            schema_version SMALLINT NOT NULL DEFAULT 1
        )",
        "CREATE TABLE IF NOT EXISTS order_status_history (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
            from_status TEXT,
            to_status TEXT NOT NULL,
            changed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            changed_by UUID,
            source TEXT NOT NULL DEFAULT 'system',
            metadata JSONB NOT NULL DEFAULT '{}'::jsonb
        )",
        "CREATE INDEX IF NOT EXISTS idx_order_status_history_order ON order_status_history (order_id, changed_at)",
        // Fresh-DB healing (continued): post-1700000022 chain columns/tables
        // (payment_method from 1700000045; promo/referral from 1790000016
        // and 1700000051).
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS payment_method TEXT NOT NULL DEFAULT 'crypto'",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS promo_code_id UUID REFERENCES promo_codes(id) ON DELETE SET NULL",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS discount_amount DECIMAL(10,2) NOT NULL DEFAULT 0",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS free_shipping BOOLEAN NOT NULL DEFAULT false",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS referral_code TEXT",
        "CREATE TABLE IF NOT EXISTS promo_code_usages (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            promo_code_id UUID NOT NULL REFERENCES promo_codes(id) ON DELETE CASCADE,
            order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
            user_email TEXT NOT NULL,
            discount_applied DECIMAL(10,2) NOT NULL DEFAULT 0,
            used_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (order_id)
        )",
        "CREATE TABLE IF NOT EXISTS affiliates (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            user_id UUID REFERENCES users(id) ON DELETE SET NULL,
            code TEXT NOT NULL UNIQUE,
            commission_rate DECIMAL(5,4) NOT NULL DEFAULT 0.1000,
            is_active BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS affiliate_referrals (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            affiliate_id UUID NOT NULL REFERENCES affiliates(id) ON DELETE CASCADE,
            order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
            order_total DECIMAL(10,2) NOT NULL,
            commission_amount DECIMAL(10,2) NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            approved_at TIMESTAMPTZ,
            paid_at TIMESTAMPTZ,
            UNIQUE (order_id)
        )",
        // Fresh-DB healing: the migration chain aborts on known historical
        // ordering bugs (e.g. 1700000021 ALTERs product_reviews before
        // 1700000028 creates it), which skips every LATER migration on a
        // clean database. These patches recreate the post-abort schema
        // so fresh deployments converge like drifted ones (from
        // 1785612002 / 1700000060 / 1700000047 / 1790000009).
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS insurance_enabled BOOLEAN NOT NULL DEFAULT false",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS insurance_fee DECIMAL(10,2) NOT NULL DEFAULT 0.00",
        "CREATE TABLE IF NOT EXISTS shipping_claims (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            order_id UUID NOT NULL REFERENCES orders(id),
            business_days_delayed INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'open',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        // The 1785612002 migration creates the full 14-column table, but if
        // the minimal boot-patch table above already exists the migration's
        // CREATE TABLE IF NOT EXISTS is skipped. Ensure the full columns.
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS claim_type TEXT NOT NULL DEFAULT 'late_delivery'",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS requested_remedy TEXT",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS remedy TEXT",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS delay_threshold_bd INTEGER",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS claim_date TIMESTAMPTZ NOT NULL DEFAULT now()",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS resolved_at TIMESTAMPTZ",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS resolution_note TEXT",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS created_by TEXT",
        "ALTER TABLE shipping_claims ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now()",
        "CREATE TABLE IF NOT EXISTS email_log (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            message_id TEXT,
            template_name TEXT NOT NULL,
            recipient TEXT NOT NULL,
            subject TEXT NOT NULL,
            order_id UUID REFERENCES orders(id) ON DELETE SET NULL,
            status TEXT NOT NULL DEFAULT 'sent',
            attempts INTEGER NOT NULL DEFAULT 1,
            error_message TEXT,
            sent_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            metadata JSONB
        )",
        "CREATE INDEX IF NOT EXISTS idx_email_log_sent_at ON email_log (sent_at DESC)",
        "CREATE TABLE IF NOT EXISTS loyalty_accounts (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            user_id UUID NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
            points_balance INTEGER NOT NULL DEFAULT 0,
            lifetime_points INTEGER NOT NULL DEFAULT 0,
            tier TEXT NOT NULL DEFAULT 'bronze',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS loyalty_transactions (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            account_id UUID NOT NULL REFERENCES loyalty_accounts(id) ON DELETE CASCADE,
            order_id UUID REFERENCES orders(id) ON DELETE SET NULL,
            points INTEGER NOT NULL,
            reason TEXT NOT NULL,
            balance_after INTEGER NOT NULL,
            expires_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS checkout_sessions (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            email TEXT NOT NULL,
            cart JSONB NOT NULL DEFAULT '[]'::jsonb,
            locale TEXT NOT NULL,
            display_currency TEXT NOT NULL,
            session_id UUID NOT NULL,
            visitor_id TEXT,
            ip_address INET,
            country TEXT,
            city TEXT,
            latitude DOUBLE PRECISION,
            longitude DOUBLE PRECISION,
            referrer TEXT,
            utm_source TEXT,
            utm_medium TEXT,
            utm_campaign TEXT,
            utm_term TEXT,
            utm_content TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            converted_at TIMESTAMPTZ,
            converted_order_id UUID
        )",
        // menu_item_ops table (food-ops dayparts/86'ing/prep) -- from 1790000020.
        "CREATE TABLE IF NOT EXISTS menu_item_ops (
            variant_id     UUID PRIMARY KEY REFERENCES product_variants(id) ON DELETE CASCADE,
            prep_minutes   INTEGER NOT NULL DEFAULT 15,
            sold_out       BOOLEAN NOT NULL DEFAULT false,
            sold_out_at    TIMESTAMPTZ,
            sold_out_until TIMESTAMPTZ,
            daypart_start  TIME,
            daypart_end    TIME,
            days           INTEGER[] NOT NULL DEFAULT '{}',
            updated_at     TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_menu_item_ops_sold_out
            ON public.menu_item_ops (sold_out) WHERE sold_out",
        "CREATE TABLE IF NOT EXISTS domain_events (
            id UUID PRIMARY KEY,
            topic TEXT NOT NULL,
            kind TEXT NOT NULL,
            payload JSONB NOT NULL DEFAULT 'null'::jsonb,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            published_at TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS idx_domain_events_unpublished
            ON public.domain_events (created_at)
            WHERE published_at IS NULL",
        // gocardless_mandate_id on subscriptions -- from 1700000037
        "ALTER TABLE subscriptions ADD COLUMN IF NOT EXISTS gocardless_mandate_id text",
        // Relax cadence_days constraint -- from 1700000039
        "ALTER TABLE subscriptions DROP CONSTRAINT IF EXISTS subscriptions_cadence_days_check",
        "ALTER TABLE subscriptions ADD CONSTRAINT subscriptions_cadence_days_check CHECK (cadence_days >= 7 AND cadence_days <= 365)",
        // gocardless_payments table -- from 1700000036
        "CREATE TABLE IF NOT EXISTS gocardless_payments (
            id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
            order_id uuid NOT NULL REFERENCES orders(id),
            gocardless_payment_id text,
            mandate_id text NOT NULL,
            redirect_flow_id text,
            amount decimal(20,2) NOT NULL,
            currency text NOT NULL DEFAULT 'GBP',
            status text NOT NULL DEFAULT 'pending_submission',
            charge_date date,
            paid_at timestamptz,
            failed_at timestamptz,
            created_at timestamptz NOT NULL DEFAULT now(),
            updated_at timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_gocardless_payments_order_id ON gocardless_payments (order_id)",
        "CREATE INDEX IF NOT EXISTS idx_gocardless_payments_gc_id ON gocardless_payments (gocardless_payment_id)",
        "CREATE INDEX IF NOT EXISTS idx_gocardless_payments_mandate ON gocardless_payments (mandate_id)",
        // abandoned_reminder_sent_at on orders -- from 1700000038
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS abandoned_reminder_sent_at timestamptz",
        // network on payments -- from 1700000040_add_network_to_payments
        "ALTER TABLE payments ADD COLUMN IF NOT EXISTS network text NOT NULL DEFAULT 'mainnet'",
        // Solana coin types -- from 1700000042_add_solana_coins
        // ALTER TYPE ... ADD VALUE can't run in a transaction, so we patch it here.
        "ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol'",
        "ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol_usdt'",
        "ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol_usdc'",
        // batch columns from 1700000025_enhance_batch_tracking
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS manufacturer TEXT",
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS manufacturing_facility TEXT",
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS test_methods JSONB DEFAULT '[]'::jsonb",
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS certificates JSONB DEFAULT '[]'::jsonb",
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS status_history JSONB DEFAULT '[]'::jsonb",
        // Per-constituent purity/content measurements (from Janoshik/manufacturer
        // reports) surfaced on the product page as a headline stat block.
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS constituents JSONB DEFAULT '[]'::jsonb",
        // Materialized view for forecast -- from 1700000019
        "CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_sales_velocity AS SELECT oi.product_variant_id, p.name AS product_name, pv.name AS variant_name, COALESCE(SUM(oi.quantity), 0)::numeric / 30.0 AS daily_velocity, pv.stock AS current_stock, CASE WHEN SUM(oi.quantity) = 0 OR SUM(oi.quantity) IS NULL THEN NULL ELSE pv.stock / (SUM(oi.quantity)::numeric / 30.0) END AS days_until_stockout FROM product_variants pv JOIN products p ON p.id = pv.product_id LEFT JOIN order_items oi ON oi.product_variant_id = pv.id LEFT JOIN orders o ON o.id = oi.order_id AND o.created_at > NOW() - INTERVAL '30 days' AND o.status NOT IN ('cancelled', 'refunded') WHERE pv.is_active = true GROUP BY oi.product_variant_id, p.name, pv.name, pv.stock",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_sales_velocity_variant ON public.mv_sales_velocity (product_variant_id)",
        // display_image and display_price columns -- from 1700000043
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS display_image TEXT",
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS display_price DECIMAL(10, 2)",
        // Product-level assays -- from 1790000006_product_level_assays; /full
        // queries select p.assay_constituents, so a missing column 500s every
        // product page. (The one-time batch backfill stays in the migration.)
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS assay_constituents JSONB NOT NULL DEFAULT '[]'::jsonb",
        // Historical product slugs preserve old URLs after an admin rename.
        "CREATE TABLE IF NOT EXISTS product_slug_history (
            slug TEXT PRIMARY KEY,
            product_id UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_product_slug_history_product ON product_slug_history (product_id)",
        // Extended batch_status enum values
        "ALTER TYPE batch_status ADD VALUE IF NOT EXISTS 'quarantined'",
        "ALTER TYPE batch_status ADD VALUE IF NOT EXISTS 'consumed'",
        // under_review order status -- from 1790000008_add_order_under_review;
        // the bank-rail reconciler and confirm-payment shortfall path write it,
        // so a missing enum value fails every reconciler cycle.
        "ALTER TYPE public.order_status ADD VALUE IF NOT EXISTS 'under_review' AFTER 'processing'",
        // Collection fulfilment statuses (ecom-fulfilment strategy port):
        // paid → ready_for_collection → collected for takeaway/collection
        // orders. ALTER TYPE ADD VALUE cannot run inside a transaction,
        // hence the patch runner (same precedent as under_review).
        "ALTER TYPE public.order_status ADD VALUE IF NOT EXISTS 'ready_for_collection' AFTER 'shipped'",
        "ALTER TYPE public.order_status ADD VALUE IF NOT EXISTS 'collected' AFTER 'delivered'",
        // Fulfilment method discriminator on orders. NULL = legacy
        // shipment (every existing row); new orders persist the strategy
        // that owns their lifecycle.
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS fulfilment_method text",
        // fulfilment_method was added as bare nullable text, leaving legacy
        // rows NULL — and OrderRow decodes it as non-Option String, so every
        // admin order query 500'd on legacy data (prod: 183/194 rows NULL).
        // Backfill + set the default the column was always meant to have.
        "UPDATE orders SET fulfilment_method = 'shipment' WHERE fulfilment_method IS NULL",
        "ALTER TABLE orders ALTER COLUMN fulfilment_method SET DEFAULT 'shipment'",
        // Affiliate auto-approve previously keyed on 'delivered' only;
        // 'collected' is the same "customer has the goods" terminal
        // state for collection orders. Recreate the trigger function
        // with the extended terminal set (idempotent CREATE OR REPLACE,
        // body mirrors migration 1790000016).
        "CREATE OR REPLACE FUNCTION public.sync_referral_on_order_status()
         RETURNS TRIGGER AS $$
         BEGIN
             IF (NEW.status IN ('delivered', 'collected') AND OLD.status IS DISTINCT FROM NEW.status) THEN
                 UPDATE public.affiliate_referrals
                    SET status = 'approved', approved_at = NOW()
                  WHERE order_id = NEW.id AND status = 'pending';
             ELSIF (NEW.status IN ('cancelled', 'refunded')) THEN
                 UPDATE public.affiliate_referrals
                    SET status = 'rejected'
                  WHERE order_id = NEW.id AND status IN ('pending', 'approved');
             END IF;
             RETURN NEW;
         END;
         $$ LANGUAGE plpgsql",
        // capi_sent_at on orders -- Server-Side Conversions API dedup marker
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS capi_sent_at TIMESTAMPTZ",
        // reorder_reminders table -- tracks sent reorder reminder emails (one per cycle)
        "CREATE TABLE IF NOT EXISTS reorder_reminders (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            email TEXT NOT NULL,
            product_variant_id UUID NOT NULL,
            last_order_date TIMESTAMPTZ NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_reorder_reminders_email_variant ON reorder_reminders (email, product_variant_id)",
        "CREATE INDEX IF NOT EXISTS idx_reorder_reminders_created_at ON reorder_reminders (created_at)",
        // email_suppressions table -- one-click marketing opt-out (email level).
        // Written by GET /api/v1/emails/unsubscribe (HMAC-signed link) and
        // consulted by the abandoned-cart and reorder-reminder workers.
        "CREATE TABLE IF NOT EXISTS email_suppressions (
            email TEXT PRIMARY KEY,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        // Exact rendered email HTML for admin previews (nullable for legacy rows).
        "ALTER TABLE email_log ADD COLUMN IF NOT EXISTS html_body TEXT",
        // Provider delivery outcomes -- from 1790000007_email_log_delivery_status;
        // written by the Resend webhook handler.
        "ALTER TABLE email_log ADD COLUMN IF NOT EXISTS delivery_status TEXT",
        "ALTER TABLE email_log ADD COLUMN IF NOT EXISTS bounce_reason TEXT",
        // cas_number column on products -- regulatory compliance
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS cas_number TEXT",
        // hs_code column on products -- customs/international shipping
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS hs_code TEXT",
        // country_of_origin column on products -- customs compliance
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS country_of_origin TEXT",
        // regulatory_flags table -- stores ECHA SVHC / ANNEX XVII scan results
        "CREATE TABLE IF NOT EXISTS regulatory_flags (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            product_id UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
            cas_number TEXT NOT NULL,
            regulation_type TEXT NOT NULL,
            regulation_detail TEXT,
            region TEXT NOT NULL DEFAULT 'EU',
            status TEXT NOT NULL DEFAULT 'flagged',
            scanned_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            UNIQUE(product_id, cas_number, region)
        )",
        "CREATE INDEX IF NOT EXISTS idx_regulatory_flags_product ON regulatory_flags(product_id)",
        "CREATE INDEX IF NOT EXISTS idx_regulatory_flags_status ON regulatory_flags(status) WHERE status = 'flagged'",
        // purchase_orders table -- B2B purchase order + invoice system (Feature 2)
        "CREATE TABLE IF NOT EXISTS purchase_orders (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            po_number TEXT UNIQUE NOT NULL,
            user_id UUID REFERENCES users(id),
            company_name TEXT NOT NULL,
            company_email TEXT NOT NULL,
            company_address TEXT,
            vat_number TEXT,
            order_id UUID REFERENCES orders(id),
            net_terms_days INTEGER NOT NULL DEFAULT 30,
            status TEXT NOT NULL DEFAULT 'pending',
            total_amount DECIMAL(10,2) NOT NULL,
            currency TEXT NOT NULL DEFAULT 'GBP',
            notes TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_purchase_orders_status ON purchase_orders(status)",
        "CREATE INDEX IF NOT EXISTS idx_purchase_orders_user ON purchase_orders(user_id)",
        // invoice_number + invoice_sent_at on orders -- branded invoice system
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS invoice_number TEXT",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS invoice_sent_at TIMESTAMPTZ",
        // Manual shipping/delivered notification timestamps (explicit admin
        // actions — no longer auto-sent on status change).
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS shipping_email_sent_at TIMESTAMPTZ",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS delivered_email_sent_at TIMESTAMPTZ",
        // Invoice numbers are UK-VAT identity: two invoices must never share
        // one. The number is DERIVED (INV-{order_number}), so uniqueness is
        // inherited from order_number's UNIQUE constraint — but derived is
        // not enforced. The partial unique index makes a duplicate invoice
        // number unrepresentable at the storage layer, and the lookup keeps
        // its index (a unique index is its own lookup path).
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_orders_invoice_number
            ON orders (invoice_number) WHERE invoice_number IS NOT NULL",
        "DROP INDEX IF EXISTS idx_orders_invoice_number",
        // Refund lifecycle columns -- enhanced refund management
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS processed_at TIMESTAMPTZ",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS notes TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS reason_category TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS customer_requested BOOLEAN DEFAULT false",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS refund_method TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS customer_message TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS admin_notes TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS tracking_number TEXT",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS return_received BOOLEAN DEFAULT false",
        "ALTER TABLE refunds ADD COLUMN IF NOT EXISTS return_received_at TIMESTAMPTZ",
        "CREATE INDEX IF NOT EXISTS idx_refunds_status ON refunds (status)",
        "CREATE INDEX IF NOT EXISTS idx_refunds_created_at ON refunds (created_at DESC)",
        // Extended refund_status enum values for the full lifecycle
        "ALTER TYPE refund_status ADD VALUE IF NOT EXISTS 'approved'",
        "ALTER TYPE refund_status ADD VALUE IF NOT EXISTS 'rejected'",
        // ── Coupons / promo codes system ──────────────────────────────
        "CREATE TABLE IF NOT EXISTS promo_codes (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            code TEXT UNIQUE NOT NULL,
            description TEXT,
            discount_type TEXT NOT NULL,
            discount_value DECIMAL(10,2) NOT NULL,
            min_order_amount DECIMAL(10,2) DEFAULT 0,
            max_discount_amount DECIMAL(10,2),
            max_uses INTEGER,
            max_uses_per_customer INTEGER DEFAULT 1,
            valid_from TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            valid_until TIMESTAMPTZ,
            is_active BOOLEAN NOT NULL DEFAULT true,
            applicable_category TEXT,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
        "CREATE INDEX IF NOT EXISTS idx_promo_codes_code ON promo_codes(code) WHERE is_active = true",
        "CREATE INDEX IF NOT EXISTS idx_promo_codes_active ON promo_codes(is_active, valid_from, valid_until)",
        "CREATE TABLE IF NOT EXISTS promo_code_usages (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            promo_code_id UUID NOT NULL REFERENCES promo_codes(id) ON DELETE CASCADE,
            order_id UUID NOT NULL REFERENCES orders(id),
            user_email TEXT NOT NULL,
            discount_applied DECIMAL(10,2) NOT NULL,
            used_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            UNIQUE(order_id)
        )",
        "CREATE INDEX IF NOT EXISTS idx_promo_usages_code ON promo_code_usages(promo_code_id)",
        "CREATE INDEX IF NOT EXISTS idx_promo_usages_email ON promo_code_usages(user_email)",
        // Denormalised promo code text on orders so the invoice can show the
        // code without a promo_codes join (discount_amount is already stored
        // by the promo migration; the code string is the missing half).
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS promo_code TEXT",
        // ── Product recommendations (co-purchase materialized view) ────
        "CREATE MATERIALIZED VIEW IF NOT EXISTS mv_product_co_purchases AS
            SELECT
                oi1.product_variant_id AS variant_a,
                oi2.product_variant_id AS variant_b,
                COUNT(DISTINCT oi1.order_id) AS co_purchase_count
            FROM order_items oi1
            JOIN order_items oi2
                ON oi1.order_id = oi2.order_id
                AND oi1.product_variant_id < oi2.product_variant_id
            JOIN orders o ON o.id = oi1.order_id
            WHERE o.status NOT IN ('cancelled', 'refunded')
            GROUP BY oi1.product_variant_id, oi2.product_variant_id
            HAVING COUNT(DISTINCT oi1.order_id) >= 2",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_co_purchases_ab
            ON mv_product_co_purchases(variant_a, variant_b)",
        // An interrupted `REFRESH MATERIALIZED VIEW CONCURRENTLY` (e.g. a
        // deploy killed during startup) leaves a `_tmp_idx` temp index that
        // breaks every later concurrent refresh until dropped. Self-heal.
        "DROP INDEX IF EXISTS mv_product_co_purchases__tmp_idx",
        // ── Tax rates table + seed defaults ────────────────────────────
        "CREATE TABLE IF NOT EXISTS tax_rates (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            country_code TEXT NOT NULL,
            region_code TEXT,
            rate DECIMAL(5,4) NOT NULL,
            tax_type TEXT NOT NULL DEFAULT 'vat',
            display_name TEXT NOT NULL DEFAULT 'VAT',
            threshold DECIMAL(10,2),
            is_active BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            UNIQUE(country_code, region_code)
        )",
        "CREATE INDEX IF NOT EXISTS idx_tax_rates_country ON tax_rates(country_code) WHERE is_active = true",
        // The seed's ON CONFLICT (country_code) needs a single-column unique
        // index; tables created before this patch only carry the composite
        // UNIQUE(country_code, region_code), which does not satisfy it.
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_tax_rates_country_unique ON tax_rates(country_code)",
        "INSERT INTO tax_rates (country_code, rate, tax_type, display_name) VALUES
            ('GB', 0.20, 'vat', 'VAT'),
            ('DE', 0.19, 'vat', 'MwSt'),
            ('FR', 0.20, 'vat', 'TVA'),
            ('ES', 0.21, 'vat', 'IVA'),
            ('IT', 0.22, 'vat', 'IVA'),
            ('NL', 0.21, 'vat', 'BTW'),
            ('IE', 0.23, 'vat', 'VAT'),
            ('PT', 0.23, 'vat', 'IVA'),
            ('US', 0.00, 'sales_tax', 'Sales Tax'),
            ('AU', 0.10, 'gst', 'GST'),
            ('NZ', 0.15, 'gst', 'GST')
        ON CONFLICT (country_code) DO NOTHING",
        // Deliberately NO synchronous `REFRESH MATERIALIZED VIEW CONCURRENTLY`
        // here: it blocks startup on an ACCESS EXCLUSIVE lock when a concurrent
        // deploy holds it (stalled a production deploy until Render timed out).
        // The data_retention worker refreshes this view every cycle instead
        // (post-bind, distributed lock, failure-tolerant).
        // ── v7 multi-currency FX lock columns (from 1785612000_orders_fx_lock) ──
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS display_currency CHAR(3) NOT NULL DEFAULT 'GBP'",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS display_total NUMERIC(10,2) NOT NULL DEFAULT 0.00",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS fx_rate_locked NUMERIC(14,6) NOT NULL DEFAULT 1.0",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS fx_rate_locked_at TIMESTAMPTZ NOT NULL DEFAULT now()",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS fx_rate_source TEXT NOT NULL DEFAULT 'ecb_14:15+boe_16:00'",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS fx_rate_lock_expires_at TIMESTAMPTZ NOT NULL DEFAULT now() + INTERVAL '30 minutes'",
        "CREATE INDEX IF NOT EXISTS idx_orders_fx_lock_expires ON orders(fx_rate_lock_expires_at)",
        "ALTER TABLE orders DROP CONSTRAINT IF EXISTS display_currency_supported",
        "ALTER TABLE orders ADD CONSTRAINT display_currency_supported CHECK (display_currency IN ('GBP','EUR','USD','SEK','DKK','NOK','PLN'))",
        // ── v1.52.2 batches.assay constituents (from product_repo full-detail
        // query). No migration ever created this column — fresh databases
        // 500'd every product detail page. Idempotent, no-op where present.
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS constituent_label TEXT",
        // ── v1.108.0 batches.purity (HPLC assay value from the lab
        // certificate; surfaced on /full batch cards, batches/lookup, and
        // the certifications index). Twin of 1794500000_batch_purity.
        "ALTER TABLE batches ADD COLUMN IF NOT EXISTS purity NUMERIC(5, 2)",
        // fx_rates_snapshot table (from 1785612001_fx_rates_snapshot)
        "CREATE TABLE IF NOT EXISTS fx_rates_snapshot (
            source TEXT NOT NULL,
            base_currency CHAR(3) NOT NULL,
            quote_currency CHAR(3) NOT NULL,
            rate NUMERIC(14,6) NOT NULL,
            as_of DATE NOT NULL,
            fetched_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (source, base_currency, quote_currency, as_of)
        )",
        "CREATE INDEX IF NOT EXISTS idx_fx_rates_lookup ON fx_rates_snapshot (quote_currency, as_of DESC)",
        // ── v1.54.18 crypto-cashback ledger reason (from
        // 17900000151_crypto_cashback_reason). The sqlx chain stalls at a
        // checksum-mismatched older migration on long-lived databases, so the
        // widening is re-applied here every boot (idempotent).
        "ALTER TABLE store_credit_transactions DROP CONSTRAINT IF EXISTS store_credit_transactions_reason_check",
        "ALTER TABLE store_credit_transactions ADD CONSTRAINT store_credit_transactions_reason_check CHECK (reason IN ('refund','redemption','release','adjustment','admin_grant','creator_earning','crypto_cashback_10pct','black_friday_credit_back'))",
        // ── v1.112.0 black-friday credit-back exactly-once — the tiered
        // credit-back perk mirrors the cashback escalation: one grant per
        // order at the schema layer, with the brand hook's advisory lock +
        // COUNT as the readable pre-check (constraints over checks).
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_store_credit_bf_credit_order ON store_credit_transactions (order_id) WHERE reason = 'black_friday_credit_back' AND order_id IS NOT NULL",
        // ── v1.106.0 crypto-cashback exactly-once (from
        // 1793448000_cashback_unique_order). One crypto_cashback_10pct
        // grant per order at the schema layer (KP cycle 14 iteration 1
        // escalation); the brand hook's advisory lock + COUNT remain the
        // pre-check layer. order_id is NULL for non-order credits, which
        // may repeat legitimately.
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_store_credit_cashback_order ON store_credit_transactions (order_id) WHERE reason = 'crypto_cashback_10pct' AND order_id IS NOT NULL",
        // ── v1.54.19 NiftiPay card-to-crypto rows (from
        // 17900000161_niftipay_payments). Boot-patched because long-lived
        // databases stall the sqlx chain at the 1700000020 checksum
        // mismatch; mirrors the fena_payments table shape.
        "CREATE TABLE IF NOT EXISTS niftipay_payments (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
            niftipay_order_id TEXT NOT NULL,
            reference TEXT NOT NULL,
            fiat_amount NUMERIC(10,2) NOT NULL,
            fiat_currency CHAR(3) NOT NULL DEFAULT 'GBP',
            network TEXT NOT NULL DEFAULT 'ETH',
            asset TEXT NOT NULL DEFAULT 'USDT',
            status TEXT NOT NULL DEFAULT 'pending',
            checkout_url TEXT NOT NULL,
            paid_at TIMESTAMPTZ,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_niftipay_payments_order ON niftipay_payments(order_id)",
        "CREATE INDEX IF NOT EXISTS idx_niftipay_payments_niftipay_id ON niftipay_payments(niftipay_order_id)",
        "CREATE INDEX IF NOT EXISTS idx_niftipay_payments_reference ON niftipay_payments(reference)",
        // ── Marketplace vendors schema (from 1790000113_marketplace_vendors
        // + 17900000171_vendor_user_scoping). Boot-patched because the sqlx
        // chain stalls at the 1700000020 checksum mismatch on long-lived
        // databases — without these, /api/v1/products 500s on
        // products.vendor_id / product_variants.is_vegetarian. Food-ops-only
        // tables (rider_profiles, dispatch_zones) are patched further down
        // (dispatch dependency chain) solely as delivery_runs dependencies;
        // commerce binaries never query them.
        "CREATE TABLE IF NOT EXISTS vendors (            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),            name TEXT NOT NULL,            slug TEXT NOT NULL UNIQUE,            logo_url TEXT,            hero_image_url TEXT,            address JSONB NOT NULL DEFAULT '{}'::jsonb,            hours JSONB NOT NULL DEFAULT '[]'::jsonb,            phone TEXT,            prep_minutes INTEGER NOT NULL DEFAULT 15,            status TEXT NOT NULL DEFAULT 'onboarding',            commission_percent NUMERIC(5, 2) NOT NULL DEFAULT 0 CHECK (commission_percent >= 0 AND commission_percent <= 100),            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "CREATE INDEX IF NOT EXISTS idx_vendors_slug ON vendors(slug)",
        "CREATE INDEX IF NOT EXISTS idx_vendors_status ON vendors(status)",
        "ALTER TABLE products ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES vendors(id) ON DELETE SET NULL",
        "CREATE INDEX IF NOT EXISTS idx_products_vendor ON products(vendor_id)",
        "ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_vegetarian BOOLEAN",
        "ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_vegan BOOLEAN",
        "ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_halal BOOLEAN",
        "ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS is_gluten_free BOOLEAN",
        "ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS allergens TEXT[] NOT NULL DEFAULT '{}'",
        "ALTER TABLE orders ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES vendors(id) ON DELETE SET NULL",
        "CREATE INDEX IF NOT EXISTS idx_orders_vendor ON orders(vendor_id)",
        "ALTER TABLE users ADD COLUMN IF NOT EXISTS vendor_id UUID REFERENCES vendors(id) ON DELETE SET NULL",
        "CREATE INDEX IF NOT EXISTS idx_users_vendor_id ON users (vendor_id) WHERE vendor_id IS NOT NULL",
        "CREATE TABLE IF NOT EXISTS vendor_commission_entries (            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),            order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,            vendor_id UUID NOT NULL REFERENCES vendors(id) ON DELETE CASCADE,            subtotal NUMERIC(12, 2) NOT NULL,            commission_percent NUMERIC(5, 2) NOT NULL,            commission_amount NUMERIC(12, 2) NOT NULL,            vendor_amount NUMERIC(12, 2) NOT NULL,            status TEXT NOT NULL DEFAULT 'pending',            created_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_vendor_commission_order ON vendor_commission_entries(order_id)",
        "CREATE INDEX IF NOT EXISTS idx_vendor_commission_vendor ON vendor_commission_entries(vendor_id)",
        // ── GDPR audit trail (from 17900000191_gdpr_audit). P0: the erasure
        // endpoint calls record_gdpr_audit with `?` — on databases where the
        // migration never ran, erasure anonymized the customer and THEN
        // 500'd. The trail must exist wherever erasure can run.
        "CREATE TABLE IF NOT EXISTS public.gdpr_audit (            id UUID PRIMARY KEY,            subject_hash TEXT NOT NULL,            operation TEXT NOT NULL,            actor TEXT NOT NULL,            details JSONB NOT NULL DEFAULT '{}'::jsonb,            created_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "CREATE INDEX IF NOT EXISTS idx_gdpr_audit_subject ON public.gdpr_audit (subject_hash, created_at)",
        // ── Admin stream indexes (from 1790000021_stream_indexes). The SSE
        // diff-poll runs every 5s per connected admin; without these each
        // poll seq-scans orders/payments/refunds/alert_history.
        "CREATE INDEX IF NOT EXISTS idx_orders_updated_at_id ON public.orders (updated_at, id)",
        "CREATE INDEX IF NOT EXISTS idx_orders_status_updated_at ON public.orders (status, updated_at)",
        "CREATE INDEX IF NOT EXISTS idx_payments_updated_at_id ON public.payments (updated_at, id)",
        "CREATE INDEX IF NOT EXISTS idx_refunds_updated_at_id ON public.refunds (updated_at, id)",
        "CREATE INDEX IF NOT EXISTS idx_alert_history_sent_at_id ON public.alert_history (sent_at, id)",
        // ── Marketplace identity roles (from 17900000171). Values are inert
        // until food-ops ships, but admin/user-role parsing in auth
        // middleware must not encounter a role string the TYPE rejects.
        // IF NOT EXISTS keeps re-runs no-ops; safe in autocommit (each patch
        // statement runs standalone) on PG 12+.
        "ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'vendor_staff' AFTER 'customer'",
        "ALTER TYPE public.user_role ADD VALUE IF NOT EXISTS 'rider' AFTER 'vendor_staff'",
        // ── Dispatch dependency chain (dispatch_zones → rider_profiles →
        // delivery_runs). The 1004 comment above declared rider_profiles
        // deliberately unpatched, but delivery_runs' NOT NULL FK to it made
        // the whole delivery_runs block fail on long-lived databases that
        // lack the food-ops migrations (5 boot WARNs per boot). These are
        // migration-exact (1749999999 + 1790000112) idempotent shapes;
        // commerce binaries never query them, but creating empty tables is
        // inert and converges the patch chain with the migration chain.
        "CREATE TABLE IF NOT EXISTS public.dispatch_zones (            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),            name TEXT NOT NULL,            area TEXT,            created_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "CREATE TABLE IF NOT EXISTS public.rider_profiles (            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),            user_id UUID NOT NULL UNIQUE REFERENCES public.users(id) ON DELETE CASCADE,            name TEXT NOT NULL,            phone TEXT,            vehicle_type TEXT,            is_active BOOLEAN NOT NULL DEFAULT true,            zone_id UUID REFERENCES public.dispatch_zones(id),            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "CREATE INDEX IF NOT EXISTS idx_rider_profiles_user ON public.rider_profiles (user_id)",
        "CREATE INDEX IF NOT EXISTS idx_rider_profiles_zone ON public.rider_profiles (zone_id, is_active)",
        // ── Locker sites (from 17900000181_delivery_runs). NOT food-ops-only:
        // the core order INSERT (order_repo::create) references
        // orders.locker_site_id, so order creation 500s without it.
        "CREATE TABLE IF NOT EXISTS public.locker_sites (            id UUID PRIMARY KEY,            name TEXT NOT NULL,            slug TEXT NOT NULL UNIQUE,            address JSONB NOT NULL DEFAULT '{}'::jsonb,            lat DOUBLE PRECISION,            lng DOUBLE PRECISION,            hours JSONB NOT NULL DEFAULT '{}'::jsonb,            instructions TEXT,            status TEXT NOT NULL DEFAULT 'active',            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()        )",
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS locker_site_id UUID REFERENCES public.locker_sites(id)",
        // ── Delivery runs (from 17900000181_delivery_runs). Same release as
        // locker_sites: the courier endpoints hard-require these tables, so
        // stalled-chain deployments need the twins (fresh-chain rule).
        "CREATE TABLE IF NOT EXISTS public.delivery_runs (            id UUID PRIMARY KEY,            rider_profile_id UUID NOT NULL REFERENCES public.rider_profiles(id),            status TEXT NOT NULL DEFAULT 'planned',            vehicle_note TEXT,            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),            started_at TIMESTAMPTZ,            completed_at TIMESTAMPTZ        )",
        "CREATE TABLE IF NOT EXISTS public.delivery_run_stops (            id UUID PRIMARY KEY,            run_id UUID NOT NULL REFERENCES public.delivery_runs(id) ON DELETE CASCADE,            seq INT NOT NULL,            kind TEXT NOT NULL CHECK (kind IN ('pickup','dropoff')),            order_id UUID REFERENCES public.orders(id),            locker_site_id UUID REFERENCES public.locker_sites(id),            status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','collected','dropped','skipped','failed')),            note TEXT,            collected_at TIMESTAMPTZ,            dropped_at TIMESTAMPTZ,            access_code_hash TEXT,            access_code_expires_at TIMESTAMPTZ,            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),            CONSTRAINT stops_kind_target CHECK ((kind = 'pickup' AND order_id IS NOT NULL) OR (kind = 'dropoff' AND locker_site_id IS NOT NULL))        )",
        "CREATE INDEX IF NOT EXISTS idx_delivery_runs_rider ON public.delivery_runs (rider_profile_id, status)",
        "CREATE INDEX IF NOT EXISTS idx_delivery_run_stops_run ON public.delivery_run_stops (run_id, seq)",
        "CREATE INDEX IF NOT EXISTS idx_delivery_run_stops_order ON public.delivery_run_stops (order_id)",
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_active_stop_per_order ON public.delivery_run_stops (order_id) WHERE kind = 'pickup' AND status IN ('pending', 'collected')",
        // ── Gate repairs (from 1790000120_gate_repairs). Twins of the
        // migration so boot-patch-only databases converge; all idempotent.
        // (1) subscription_repo UPDATEs set updated_at on subscriptions —
        // the column never existed (every mutation failed with 42703).
        "ALTER TABLE public.subscriptions ADD COLUMN IF NOT EXISTS updated_at TIMESTAMPTZ NOT NULL DEFAULT now()",
        // (2) identity_links ON CONFLICT (visitor_id, customer_id) had no
        // matching unique constraint (every login/checkout stitch failed
        // with 42P10). Dedupe first (keep newest confirmation per pair),
        // then index — same guarantee for the email path.
        "DELETE FROM public.analytics_identity_links a USING public.analytics_identity_links b WHERE a.customer_id IS NOT NULL AND b.customer_id IS NOT NULL AND a.visitor_id = b.visitor_id AND a.customer_id = b.customer_id AND (a.last_confirmed_at, a.id) < (b.last_confirmed_at, b.id)",
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_analytics_identity_visitor_customer ON public.analytics_identity_links (visitor_id, customer_id)",
        "DELETE FROM public.analytics_identity_links a USING public.analytics_identity_links b WHERE a.email_key IS NOT NULL AND b.email_key IS NOT NULL AND a.visitor_id = b.visitor_id AND a.email_key = b.email_key AND (a.last_confirmed_at, a.id) < (b.last_confirmed_at, b.id)",
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_analytics_identity_visitor_email ON public.analytics_identity_links (visitor_id, email_key)",
        // ── Door assignment for locker dropoffs (from
        // 1790000122_delivery_run_door_label). Courier records which
        // physical compartment the order went into; buyer receiving
        // screen shows it.
        "ALTER TABLE public.delivery_run_stops ADD COLUMN IF NOT EXISTS door_label TEXT",
        // ── FSMS-05 exception log (from 1790000123_fsms_exceptions).
        // Food-safety evidence: door faults, temperature excursions,
        // allocation blocks. Immutable after insert.
        "CREATE TABLE IF NOT EXISTS public.fsms_exceptions (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            kind TEXT NOT NULL CHECK (kind IN (
                'door_fault', 'temp_excursion', 'allocation_blocked', 'other'
            )),
            locker_site_id UUID REFERENCES public.locker_sites(id) ON DELETE SET NULL,
            door_label TEXT,
            zone TEXT,
            observed_celsius NUMERIC(5, 1),
            detail TEXT NOT NULL,
            order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_fsms_exceptions_created ON public.fsms_exceptions (created_at DESC)",
        "CREATE INDEX IF NOT EXISTS idx_fsms_exceptions_kind ON public.fsms_exceptions (kind, created_at DESC)",
        // ── FSMS routine logs (from 1790000124_fsms_logs). Operational
        // attestations (handover/probe/cleaning/complaint) — append-only
        // evidence like the exceptions table.
        "CREATE TABLE IF NOT EXISTS public.fsms_logs (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            kind TEXT NOT NULL CHECK (kind IN (
                'handover', 'transport', 'probe_temp', 'cleaning', 'complaint'
            )),
            locker_site_id UUID REFERENCES public.locker_sites(id) ON DELETE SET NULL,
            vendor_id UUID REFERENCES public.vendors(id) ON DELETE SET NULL,
            order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
            door_label TEXT,
            zone TEXT,
            observed_celsius NUMERIC(5, 1),
            detail TEXT NOT NULL,
            recorded_by TEXT NOT NULL DEFAULT 'system',
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_fsms_logs_created ON public.fsms_logs (created_at DESC)",
        "CREATE INDEX IF NOT EXISTS idx_fsms_logs_kind ON public.fsms_logs (kind, created_at DESC)",
        "CREATE INDEX IF NOT EXISTS idx_fsms_logs_site ON public.fsms_logs (locker_site_id, created_at DESC) WHERE locker_site_id IS NOT NULL",
        // ── Per-order chat (from 1790000128_order_chat_messages).
        // Customer ↔ vendor messaging; admin soft-hide via `hidden`.
        "CREATE TABLE IF NOT EXISTS public.order_chat_messages (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            order_id UUID NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
            sender_role TEXT NOT NULL CHECK (sender_role IN ('customer', 'vendor', 'admin')),
            sender_user_id UUID REFERENCES public.users(id) ON DELETE SET NULL,
            body TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2000),
            hidden BOOLEAN NOT NULL DEFAULT false,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_chat_order_created ON public.order_chat_messages (order_id, created_at DESC)",
        // ── Per-item special instructions (from
        // 1790000125_order_item_notes). Customer notes ride the order
        // snapshot and surface on the kitchen board + emails.
        "ALTER TABLE public.order_items ADD COLUMN IF NOT EXISTS notes TEXT",
        // ── Paid extras per dish (from 1790000127_product_extras).
        // Catalog + JSONB snapshot on order lines; prices frozen at
        // order time.
        "CREATE TABLE IF NOT EXISTS public.product_extras (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            product_id UUID NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            price NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (price >= 0),
            sort INTEGER NOT NULL DEFAULT 0,
            is_active BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_product_extras_product ON public.product_extras (product_id, sort) WHERE is_active = true",
        "ALTER TABLE public.order_items ADD COLUMN IF NOT EXISTS extras JSONB NOT NULL DEFAULT '[]'::jsonb",
        // ── Modifier option groups (from
        // 1790000129_product_modifier_groups). Structured customize
        // groups — "Choose a side (required, pick 1)" — with per-option
        // price deltas; server-side required/min/max validation.
        "CREATE TABLE IF NOT EXISTS public.product_modifier_groups (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            product_id UUID NOT NULL REFERENCES public.products(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            required BOOLEAN NOT NULL DEFAULT false,
            min_select INTEGER NOT NULL DEFAULT 0 CHECK (min_select >= 0),
            max_select INTEGER NOT NULL DEFAULT 0 CHECK (max_select >= 0),
            sort INTEGER NOT NULL DEFAULT 0,
            is_active BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_product_modifier_groups_product ON public.product_modifier_groups (product_id, sort) WHERE is_active = true",
        "CREATE TABLE IF NOT EXISTS public.product_modifier_options (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            group_id UUID NOT NULL REFERENCES public.product_modifier_groups(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            price_delta NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (price_delta >= 0),
            sort INTEGER NOT NULL DEFAULT 0,
            is_active BOOLEAN NOT NULL DEFAULT true,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_product_modifier_options_group ON public.product_modifier_options (group_id, sort) WHERE is_active = true",
        // ── Scheduled orders (from 1790000130_order_scheduling).
        // `scheduled_for` = customer-chosen fire-at time (NULL = ASAP).
        // `scheduled_release_notified_at` = the releaser worker's
        // exactly-once release ping. No status-enum change — boards
        // read `scheduled_for` for the Scheduled display stage.
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS scheduled_for TIMESTAMPTZ",
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS scheduled_release_notified_at TIMESTAMPTZ",
        "CREATE INDEX IF NOT EXISTS idx_orders_scheduled_release ON public.orders (status, scheduled_for) WHERE scheduled_for IS NOT NULL AND scheduled_release_notified_at IS NULL",
        // ── Courier tipping (from 1790000131_order_tip). Collected
        // inside the order total; never commissionable (commission
        // splits subtotal only).
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS tip_amount NUMERIC(10,2) NOT NULL DEFAULT 0",
        // ── Chat unread tracking (from 1790000133_chat_unread).
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS chat_staff_read_at TIMESTAMPTZ",
        // ── Dispatch checkout (from 1790000135_dispatch_checkout).
        "ALTER TABLE public.dispatch_zones ADD COLUMN IF NOT EXISTS delivery_fee NUMERIC(10,2) NOT NULL DEFAULT 2.50",
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS delivery_address JSONB",
        // ── Vendor self-delivery (from 1790000136_vendor_self_delivery).
        "ALTER TABLE public.vendors ADD COLUMN IF NOT EXISTS vendor_delivers BOOLEAN NOT NULL DEFAULT false",
        "ALTER TABLE public.vendors ADD COLUMN IF NOT EXISTS vendor_delivery_fee NUMERIC(10,2) NOT NULL DEFAULT 2.50",
        "ALTER TABLE public.vendors ADD COLUMN IF NOT EXISTS vendor_delivery_radius_km DOUBLE PRECISION NOT NULL DEFAULT 5.0",
        // ── Semantic search (from 1790000137_product_embeddings).
        // pgvector must be enabled BEFORE this patch (the boot image
        // creates it; a manual CREATE EXTENSION vector is required on
        // externally-managed Postgres).
        "ALTER TABLE public.products ADD COLUMN IF NOT EXISTS embedding vector(384)",
        // ── Group ordering (from 1790000132_group_orders). Shared
        // baskets: host opens a session, participants join by code,
        // host places one combined order. `group_order` feature-gated.
        "CREATE TABLE IF NOT EXISTS public.group_order_sessions (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            vendor_id UUID NOT NULL REFERENCES public.vendors(id) ON DELETE CASCADE,
            code TEXT NOT NULL UNIQUE,
            status TEXT NOT NULL DEFAULT 'open'
                CHECK (status IN ('open', 'ordering', 'placed', 'expired', 'cancelled')),
            host_email TEXT NOT NULL,
            host_name TEXT NOT NULL DEFAULT '',
            host_token UUID NOT NULL DEFAULT gen_random_uuid(),
            fulfilment_method TEXT NOT NULL DEFAULT 'collection',
            locker_site_id UUID,
            placed_order_id UUID REFERENCES public.orders(id) ON DELETE SET NULL,
            expires_at TIMESTAMPTZ NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_group_sessions_vendor ON public.group_order_sessions (vendor_id, status)",
        "CREATE TABLE IF NOT EXISTS public.group_order_participants (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            session_id UUID NOT NULL REFERENCES public.group_order_sessions(id) ON DELETE CASCADE,
            display_name TEXT NOT NULL,
            token UUID NOT NULL DEFAULT gen_random_uuid(),
            added_total NUMERIC(10,2) NOT NULL DEFAULT 0 CHECK (added_total >= 0),
            payment_status TEXT NOT NULL DEFAULT 'unpaid'
                CHECK (payment_status IN ('unpaid', 'paid', 'failed')),
            payment_method TEXT NOT NULL DEFAULT 'counter',
            stripe_payment_intent_id TEXT,
            joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (session_id, display_name)
        )",
        "CREATE TABLE IF NOT EXISTS public.group_order_items (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            session_id UUID NOT NULL REFERENCES public.group_order_sessions(id) ON DELETE CASCADE,
            participant_id UUID NOT NULL REFERENCES public.group_order_participants(id) ON DELETE CASCADE,
            product_variant_id UUID NOT NULL REFERENCES public.product_variants(id),
            product_name TEXT NOT NULL,
            variant_name TEXT NOT NULL,
            price NUMERIC(10,2) NOT NULL CHECK (price >= 0),
            quantity INTEGER NOT NULL CHECK (quantity > 0),
            notes TEXT,
            extras JSONB NOT NULL DEFAULT '[]'::jsonb,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_group_items_participant ON public.group_order_items (participant_id)",
        "CREATE INDEX IF NOT EXISTS idx_group_items_session ON public.group_order_items (session_id)",
        // ── Payment-method type on Stripe payments (from
        // 1790000126_stripe_payment_method_type). Which method settled —
        // card, apple_pay, google_pay, link, alipay, wechat_pay, paypal,
        // pay-by-bank — so the admin list is honest across rails.
        "ALTER TABLE public.stripe_payments ADD COLUMN IF NOT EXISTS payment_method_type TEXT",
        // ── Default low-stock alert rule (alert evaluator metric
        // 'low_stock'). Seeded ONLY when no rules exist — operator-edited
        // configurations are never clobbered. Channel 'both' = history +
        // Telegram (Telegram no-ops without credentials).
        "INSERT INTO public.alert_rules (name, metric, threshold, operator, channel, is_enabled)\
         SELECT 'Low stock warning', 'low_stock', 5, 'gte', 'both', true \
         WHERE NOT EXISTS (SELECT 1 FROM public.alert_rules)",
        // ── Realtime push bridge (from 1790000121_realtime_notify).
        // pg_notify triggers wake SSE watchers on status flips; the poll
        // remains as backstop. DROP-then-CREATE: Postgres has no
        // CREATE TRIGGER IF NOT EXISTS; functions use OR REPLACE.
        "CREATE OR REPLACE FUNCTION public.notify_payment_status() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_notify('payments', json_build_object('payment_id', NEW.id, 'status', NEW.status)::text); RETURN NEW; END; $$",
        "DROP TRIGGER IF EXISTS payments_status_notify ON public.payments",
        "CREATE TRIGGER payments_status_notify AFTER UPDATE OF status ON public.payments FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION public.notify_payment_status()",
        "CREATE OR REPLACE FUNCTION public.notify_order_status() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_notify('orders', json_build_object('order_id', NEW.id, 'status', NEW.status)::text); RETURN NEW; END; $$",
        "DROP TRIGGER IF EXISTS orders_status_notify ON public.orders",
        "CREATE TRIGGER orders_status_notify AFTER UPDATE OF status ON public.orders FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status) EXECUTE FUNCTION public.notify_order_status()",
        // ── GDPR email-lookup indexes (from 1700000004_create_orders and
        // 1700000013_fix_schema_gaps). The erasure enumeration queries
        // MUST stay uncapped (completeness = compliance), so their latency
        // is fixed with indexes, not LIMITs.
        "CREATE INDEX IF NOT EXISTS idx_orders_email ON public.orders (email)",
        "CREATE INDEX IF NOT EXISTS idx_orders_email_status ON public.orders (email, status)",
        // ── Consent events (from 1790000139_create_consent_events).
        // Cookie-banner choices (POST /api/v1/analytics/consent);
        // repo-izes a table production created ad-hoc.
        "CREATE TABLE IF NOT EXISTS public.consent_events (
            id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            choice     TEXT NOT NULL,
            analytics  BOOLEAN NOT NULL DEFAULT FALSE,
            marketing  BOOLEAN NOT NULL DEFAULT FALSE,
            functional BOOLEAN NOT NULL DEFAULT FALSE,
            created_at TIMESTAMPTZ NOT NULL DEFAULT date_trunc('hour', now())
        )",
        "CREATE INDEX IF NOT EXISTS idx_consent_events_created ON public.consent_events (created_at DESC)",
        // ── Gift layer (from 1790000243_order_gift_fields — renumbered
        // from the duplicate-version 1790000138 that aborted every fresh
        // chain at first boot). Opt-in gift wrap + message on orders; the
        // message prints on the packing slip. Postgres has no ADD
        // CONSTRAINT IF NOT EXISTS, so the length check is guarded by a
        // catalog probe.
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS gift_wrap BOOLEAN NOT NULL DEFAULT FALSE",
        "ALTER TABLE public.orders ADD COLUMN IF NOT EXISTS gift_message TEXT",
        "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'chk_orders_gift_message_len') THEN \
         ALTER TABLE public.orders ADD CONSTRAINT chk_orders_gift_message_len \
         CHECK (gift_message IS NULL OR length(gift_message) <= 500); \
         END IF; END $$",
    ];

/// This runs AFTER `run_migrations` and uses IF NOT EXISTS to be safe.
/// Returns the number of failed patches (0 = all succeeded).
#[allow(clippy::too_many_lines)]
pub async fn apply_schema_patches(pool: &PgPool) -> usize {
    let patches = SCHEMA_PATCH_STATEMENTS;

    // Boot-DDL storm gate (see apply_auth_schema_patches above).
    if ddl_gate::gate_skippable(pool, "schema_patches", patches).await {
        return 0;
    }
    let mut failures = 0usize;
    for sql in patches {
        // Bound every statement: a lock-contended DDL (e.g. ACCESS EXCLUSIVE
        // on a materialized view held by a concurrent deploy) would otherwise
        // block indefinitely and stall the HTTP listener until the platform's
        // port scan gives up. 30s is generous for this idempotent patch list;
        // on timeout the patch is skipped and re-attempted on the next deploy.
        let result =
            tokio::time::timeout(Duration::from_secs(30), sqlx::query(sql).execute(pool)).await;
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                failures += 1;
                tracing::warn!(error = %e, sql = sql, "Schema patch failed");
                eprintln!("DEBUG patch failed: {e} | sql: {sql}");
            }
            Err(_) => {
                failures += 1;
                tracing::warn!(
                    sql = sql,
                    "Schema patch timed out — skipped, will retry next deploy"
                );
            }
        }
    }
    if failures > 0 {
        tracing::warn!(count = failures, "Some schema patches failed");
    } else {
        ddl_gate::gate_record(pool, "schema_patches", patches).await;
        tracing::info!("All schema patches applied successfully");
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_config_default_values() {
        let config = PoolConfig::default();
        assert_eq!(config.max_connections, 5);
        assert_eq!(config.min_connections, 1);
        assert_eq!(config.acquire_timeout_secs, 15);
        assert_eq!(config.idle_timeout_secs, 600);
        assert_eq!(config.max_lifetime_secs, 1800);
    }

    #[test]
    fn pool_config_custom_values() {
        let config = PoolConfig {
            max_connections: 50,
            min_connections: 5,
            acquire_timeout_secs: 30,
            idle_timeout_secs: 1200,
            max_lifetime_secs: 3600,
            statement_timeout_ms: 30_000,
            idle_in_transaction_timeout_ms: 60_000,
        };
        assert_eq!(config.max_connections, 50);
        assert_eq!(config.min_connections, 5);
        assert_eq!(config.acquire_timeout_secs, 30);
        assert_eq!(config.idle_timeout_secs, 1200);
        assert_eq!(config.max_lifetime_secs, 3600);
    }

    #[test]
    fn pool_config_debug_format() {
        let config = PoolConfig::default();
        let debug_str = format!("{config:?}");
        assert!(debug_str.contains("PoolConfig"));
        assert!(debug_str.contains("max_connections"));
    }

    #[test]
    fn pool_config_clone() {
        let config = PoolConfig::default();
        let cloned = config.clone();
        assert_eq!(config.max_connections, cloned.max_connections);
        assert_eq!(config.min_connections, cloned.min_connections);
    }

    #[test]
    fn pool_stats_json_format() {
        let config = PoolConfig {
            max_connections: 42,
            ..PoolConfig::default()
        };
        let stats = serde_json::json!({
            "max_connections": config.max_connections,
        });
        assert_eq!(stats["max_connections"], 42);
        assert!(stats.get("max_connections").is_some());
    }
}
