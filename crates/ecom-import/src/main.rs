//! CLI: `ecom-import` — load a Shopify products CSV into an ecom-engine
//! database through the ProductRepo contract.
//!
//! Examples:
//!   DATABASE_URL=postgres://... cargo run -p ecom-import -- \
//!     --csv products.csv --migrate --dry-run
//!   DATABASE_URL=postgres://... cargo run -p ecom-import -- \
//!     --csv products.csv --migrate
//!
//! `--migrate` runs the kernel migrations first (fresh scratch database).
//! JSON report on stdout; human progress on stderr.

use std::io::Cursor;

use clap::Parser;
use ecom_import::sink_db::{import_products, strip_tags};
use ecom_import::parse_shopify_csv;

#[derive(Parser)]
#[command(about = "Import a Shopify products CSV into an ecom-engine database")]
struct Args {
    /// Path to the Shopify products CSV export
    #[arg(long)]
    csv: String,
    /// Run kernel migrations before importing (fresh database)
    #[arg(long)]
    migrate: bool,
    /// Report what would change without writing
    #[arg(long)]
    dry_run: bool,
    /// Overwrite DATABASE_URL from this value instead of the environment
    #[arg(long, env = "DATABASE_URL")]
    database_url: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();

    let pool = ecom_db::create_pool(&args.database_url).await?;
    if args.migrate {
        ecom_db::run_migrations(&pool).await?;
        ecom_db::apply_schema_patches(&pool).await;
        eprintln!("migrations and schema patches applied");
    }

    let raw = std::fs::read(&args.csv)?;
    let products = parse_shopify_csv(Cursor::new(raw))?;
    eprintln!("parsed {} product(s)", products.len());

    let report = import_products(&pool, &products, args.dry_run).await?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    for n in &report.notes {
        eprintln!("note: {n}");
    }

    // Keep strip_tags exercised from the binary too (used by the sink).
    let _ = strip_tags("<p>ok</p>");
    Ok(())
}
