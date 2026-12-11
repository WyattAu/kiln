//! Fresh-database chain + boot-patch convergence test.
//!
//! Boots the REAL schema path — `run_migrations` (the sqlx chain) followed
//! by `apply_schema_patches` (the boot patches) — against an empty database
//! and verifies the resulting object set satisfies the drift manifest.
//!
//! This is the CI `fresh-chain` job's core: it catches self-reversing
//! migrations, ordering bugs (a file consuming a table a later file
//! creates), and divergence between the two schema paths.
//!
//! Requires `DATABASE_URL` pointing at an EMPTY postgres with the
//! `vector` and `pg_trgm` extensions available (use pgvector/pgvector:pg16;
//! `CREATE EXTENSION` is executed here). Marked `#[ignore]` — the
//! `test-integration`/`fresh-chain` CI jobs run it via `--include-ignored`.

use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; fresh-chain CI runs it via --ignored"]
async fn fresh_chain_converges_with_boot_patches() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to fresh database");

    // Ensure the extensions the chain requires (superuser on the pgvector
    // image's default superuser role).
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&pool)
        .await
        .expect("create pgvector extension");
    sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_trgm")
        .execute(&pool)
        .await
        .expect("create pg_trgm extension");

    ecom_db::run_migrations(&pool)
        .await
        .expect("sqlx migration chain must apply cleanly on a fresh database");

    let failures = ecom_db::apply_schema_patches(&pool).await;
    assert_eq!(
        failures, 0,
        "boot patches must all succeed after a clean chain run"
    );

    // Drift manifest: every object both schema paths must provide.
    // Mirrors scripts/check-schema-drift.sh — keep the two in sync.
    let tables = [
        "vendors",
        "vendor_commission_entries",
        "niftipay_payments",
        "fena_payments",
        "locker_sites",
        "gdpr_audit",
        "consent_events",
        "domain_events",
        "menu_item_ops",
        "customer_quant_scores",
        "store_credit_accounts",
        "store_credit_transactions",
        "promo_codes",
        "promo_code_usages",
        "checkout_sessions",
        "order_attribution",
        "email_log",
        "notification_queue",
        "loyalty_accounts",
        "inventory_movements",
        "consent_events",
        "fsms_exceptions",
        "fsms_logs",
    ];
    for t in tables {
        let ok: bool = sqlx::query_scalar(&format!("SELECT to_regclass('public.{t}') IS NOT NULL"))
            .fetch_one(&pool)
            .await
            .unwrap_or(false);
        assert!(ok, "MISSING TABLE after chain+patches: {t}");
    }

    let columns = [
        ("products", "vendor_id"),
        ("orders", "vendor_id"),
        ("users", "vendor_id"),
        ("orders", "invoice_number"),
        ("orders", "locker_site_id"),
        ("batches", "constituents"),
        ("batches", "deleted_at"),
        ("product_variants", "is_vegetarian"),
        ("product_variants", "allergens"),
        ("subscriptions", "updated_at"),
        ("delivery_run_stops", "door_label"),
        ("orders", "gift_wrap"),
        ("orders", "gift_message"),
        ("stripe_payments", "allowance_session_id"),
        ("stripe_payments", "allowance_day_key"),
    ];
    for (table, column) in columns {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_name = $1 AND column_name = $2",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await
        .expect("information_schema query");
        assert_eq!(n, 1, "MISSING COLUMN after chain+patches: {table}.{column}");
    }

    let enum_values = [("user_role", "vendor_staff"), ("user_role", "rider")];
    for (typ, val) in enum_values {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_enum e JOIN pg_type t ON t.oid = e.enumtypid \
             WHERE t.typname = $1 AND e.enumlabel = $2",
        )
        .bind(typ)
        .bind(val)
        .fetch_one(&pool)
        .await
        .expect("pg_enum query");
        assert_eq!(n, 1, "MISSING ENUM VALUE after chain+patches: {typ}.{val}");
    }
}
