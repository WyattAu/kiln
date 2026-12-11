//! Gated vendor-plane schema (food-ops binaries only).
//!
//! Idempotent DDL for vendors, catalog associations, and the
//! commission ledger. Commerce brands never invoke this.

use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Apply the vendor-plane DDL. Returns failed-statement count.
///
/// # Errors
///
/// Returns hard connection failures as `Err`.
pub async fn apply_vendor_schema(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS vendors (
            id                 UUID PRIMARY KEY,
            name               TEXT NOT NULL,
            commission_percent NUMERIC(5,2) NOT NULL DEFAULT 15.00,
            status             TEXT NOT NULL DEFAULT 'onboarding',
            created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
            CHECK (commission_percent >= 0 AND commission_percent <= 100)
        )",
        "CREATE TABLE IF NOT EXISTS vendor_products (
            variant_id UUID PRIMARY KEY,
            vendor_id  UUID NOT NULL REFERENCES vendors (id)
        )",
        "CREATE TABLE IF NOT EXISTS vendor_commission_ledger (
            id                 UUID PRIMARY KEY,
            order_id           UUID NOT NULL,
            vendor_id          UUID NOT NULL REFERENCES vendors (id),
            vendor_amount      NUMERIC(10,2) NOT NULL,
            platform_amount    NUMERIC(10,2) NOT NULL,
            commission_percent NUMERIC(5,2) NOT NULL,
            created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
            UNIQUE (order_id, vendor_id)
        )",
        "CREATE INDEX IF NOT EXISTS idx_vendor_ledger_vendor
            ON vendor_commission_ledger (vendor_id, created_at DESC)",
    ];

    let mut failures = 0usize;
    for ddl in statements {
        if let Err(error) = sqlx::query(ddl).execute(pool).await {
            tracing::warn!(%error, "vendor schema statement failed");
            failures += 1;
        }
    }
    Ok(failures)
}

/// Record a commission ledger entry (idempotent per order+vendor).
///
/// # Errors
///
/// Propagates `sqlx::Error` (or decimal serialization failure).
pub async fn record_commission(
    pool: &PgPool,
    id: Uuid,
    order_id: Uuid,
    vendor_id: Uuid,
    vendor_amount: rust_decimal::Decimal,
    platform_amount: rust_decimal::Decimal,
    commission_percent: rust_decimal::Decimal,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO vendor_commission_ledger
            (id, order_id, vendor_id, vendor_amount, platform_amount, commission_percent)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (order_id, vendor_id) DO NOTHING",
    )
    .bind(id)
    .bind(order_id)
    .bind(vendor_id)
    .bind(vendor_amount)
    .bind(platform_amount)
    .bind(commission_percent)
    .execute(pool)
    .await?;
    Ok(())
}
