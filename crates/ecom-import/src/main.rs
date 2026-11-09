//! CLI: `ecom-import` — load a Shopify products/customers CSV export into
//! an ecom-engine database through the kernel repo contracts.
//!
//! Examples:
//!   DATABASE_URL=postgres://... cargo run -p ecom-import -- \
//!     --csv products.csv --migrate --dry-run
//!   DATABASE_URL=postgres://... cargo run -p ecom-import -- \
//!     --csv products.csv --customers-csv customers.csv --migrate
//!
//! `--migrate` runs the kernel migrations + schema patches first (fresh
//! scratch database). The fresh-DB shortfall check fails loudly (exit 3)
//! when the applied migration count is below the embedded chain — this is
//! the pgvector case (run_migrations tolerates, sqlx aborts, boot patches
//! cover prod, but a half-migrated fresh DB 500s at runtime). JSON report
//! on stdout; human progress on stderr.

use std::io::Cursor;

use clap::Parser;
use ecom_import::discover::discover_products;
use ecom_import::parse_redirects_csv;
use ecom_import::parse_shopify_csv;
use ecom_import::parse_shopify_customers_csv;
use ecom_import::parse_shopify_orders_csv;
use ecom_import::parse_woo_products_csv;
use ecom_import::sink_db::{
    import_customers, import_orders_history, import_products, import_redirects,
};
use sqlx::migrate::MigrateDatabase;

#[derive(Parser)]
#[command(about = "Import a Shopify/WooCommerce products CSV into an ecom-engine database")]
struct Args {
    /// Product export dialect: shopify or woo
    #[arg(long, value_enum, default_value = "shopify")]
    format: Format,
    /// Path to the products CSV export
    #[arg(long)]
    csv: String,
    /// Optional path to a redirects CSV (Shopify admin export or generic
    /// source_path,target_path[,status_code])
    #[arg(long)]
    redirects_csv: Option<String>,
    /// Optional path to the Shopify customers CSV export
    #[arg(long)]
    customers_csv: Option<String>,
    /// Optional path to the Shopify orders CSV export
    #[arg(long)]
    orders_csv: Option<String>,
    /// Create the database if it does not exist
    #[arg(long)]
    create_db: bool,
    /// Run kernel migrations + schema patches before importing (fresh database)
    #[arg(long)]
    migrate: bool,
    /// Report what would change without writing
    #[arg(long)]
    dry_run: bool,
    /// Proceed even when the applied migration count is below the chain
    /// (e.g. testing boot-patch-only databases). Default is to fail loudly.
    #[arg(long)]
    allow_shortfall: bool,
    /// Crawl-discovery: enumerate the source store's live product URLs
    /// from its sitemap (crawlkit-engine) and diff against the CSV. When
    /// set, the discovery report runs INSTEAD of the database import and
    /// the process exits after printing it.
    #[arg(long)]
    crawl_origin: Option<String>,
    /// Overwrite DATABASE_URL from this value instead of the environment.
    /// Not required for --crawl-origin (discovery touches no database).
    #[arg(long, env = "DATABASE_URL", default_value = "")]
    database_url: String,
}

/// Product export dialect.
#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
enum Format {
    Shopify,
    Woo,
}

impl Format {
    const fn default() -> Self {
        Self::Shopify
    }
}

/// Fresh-DB shortfall check: applied migrations must equal the embedded
/// chain length, or the schema is half-migrated (the pgvector case).
async fn shortfall(pool: &sqlx::PgPool) -> anyhow::Result<Option<(i64, usize)>> {
    let applied: (i64,) = sqlx::query_as("SELECT count(*) FROM _sqlx_migrations")
        .fetch_one(pool)
        .await
        .unwrap_or((0,));
    let migrator = sqlx::migrate!("../ecom-db/migrations");
    let expected = migrator.migrations.len();
    if applied.0 < expected as i64 {
        Ok(Some((applied.0, expected)))
    } else {
        Ok(None)
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    // Crawl-discovery mode: report origin-vs-CSV coverage, no DB writes.
    if let Some(origin) = args.crawl_origin.as_deref() {
        let csv_handles: Vec<String> = {
            let file = std::fs::File::open(&args.csv)?;
            let products = match args.format {
                Format::Shopify => ecom_import::parse_shopify_csv(file)?,
                Format::Woo => ecom_import::parse_woo_products_csv(file)?,
            };
            products.into_iter().map(|p| p.handle).collect()
        };
        let report = discover_products(origin, &csv_handles).await?;
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .expect("discovery report serializes")
        );
        eprintln!(
            "origin products: {} | csv products: {} | missing from csv: {} | dead handles: {}",
            report.origin_product_count,
            report.csv_product_count,
            report.missing_from_csv.len(),
            report.missing_on_origin.len(),
        );
        return Ok(());
    }

    if args.database_url.is_empty() {
        anyhow::bail!("DATABASE_URL is required for database import (not for --crawl-origin)");
    }

    if args.create_db {
        sqlx::Postgres::create_database(&args.database_url).await?;
    }

    let pool = ecom_db::create_pool(&args.database_url).await?;
    if args.migrate {
        ecom_db::run_migrations(&pool).await?;
        ecom_db::apply_schema_patches(&pool).await;
        eprintln!("migrations and schema patches applied");
    }

    if let Some((applied, expected)) = shortfall(&pool).await? {
        let msg = format!(
            "migration shortfall: {applied} of {expected} applied — the chain \
             aborted (missing extension, most likely pgvector for migration \
             1700000048+). Use a pgvector-enabled Postgres image \
             (pgvector/pgvector), re-run with --migrate, or pass \
             --allow-shortfall to override."
        );
        if args.allow_shortfall {
            eprintln!("WARNING: {msg}");
        } else {
            eprintln!("error: {msg}");
            std::process::exit(3);
        }
    }

    let raw = std::fs::read(&args.csv)?;
    let products = match args.format {
        Format::Shopify => parse_shopify_csv(Cursor::new(raw))?,
        Format::Woo => parse_woo_products_csv(Cursor::new(raw))?,
    };
    eprintln!("parsed {} product(s)", products.len());
    let report = import_products(&pool, &products, args.dry_run).await?;

    let mut report = serde_json::to_value(&report)?;
    if let Some(path) = &args.redirects_csv {
        let raw = std::fs::read(path)?;
        let redirects = parse_redirects_csv(Cursor::new(raw))?;
        eprintln!("parsed {} redirect pair(s)", redirects.len());
        let rr = import_redirects(&pool, &redirects, args.dry_run).await?;
        report["redirects"] = serde_json::to_value(&rr)?;
    }
    if let Some(path) = &args.orders_csv {
        let raw = std::fs::read(path)?;
        let orders = parse_shopify_orders_csv(Cursor::new(raw))?;
        eprintln!("parsed {} order(s)", orders.len());
        let or = import_orders_history(&pool, &orders, args.dry_run).await?;
        report["orders"] = serde_json::to_value(&or)?;
    }
    if let Some(path) = &args.customers_csv {
        let raw = std::fs::read(path)?;
        let customers = parse_shopify_customers_csv(Cursor::new(raw))?;
        eprintln!("parsed {} customer row(s)", customers.len());
        let cr = import_customers(&pool, &customers, args.dry_run).await?;
        report["customers"] = serde_json::to_value(&cr)?;
    }

    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
