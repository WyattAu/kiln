//! Repository for the `tax_rates` table.
//!
//! Each row maps a country (and optional region) to a tax rate, type, and
//! display name. Used by [`calculate_tax`] and the public
//! `POST /api/v1/tax/calculate` endpoint.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `tax_rates` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct TaxRateRow {
    pub id: Uuid,
    pub country_code: String,
    pub region_code: Option<String>,
    pub rate: Decimal,
    pub tax_type: String,
    pub display_name: String,
    pub threshold: Option<Decimal>,
    pub is_active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Input for upserting a tax rate keyed by country (and optional region).
#[derive(Debug, Deserialize)]
pub struct UpsertTaxRate {
    pub country_code: String,
    pub region_code: Option<String>,
    pub rate: Decimal,
    #[serde(default = "default_tax_type")]
    pub tax_type: String,
    #[serde(default = "default_display_name")]
    pub display_name: String,
    pub threshold: Option<Decimal>,
    #[serde(default = "default_true")]
    pub is_active: bool,
}

fn default_tax_type() -> String {
    "vat".to_string()
}

fn default_display_name() -> String {
    "VAT".to_string()
}

const fn default_true() -> bool {
    true
}

/// Column list shared by every SELECT/RETURNING clause.
const TAX_COLUMNS: &str = "id, country_code, region_code, rate, tax_type, display_name, \
                           threshold, is_active, created_at";

/// Repository for tax-rate database operations.
#[derive(Clone)]
pub struct TaxRepo {
    pool: PgPool,
}

impl TaxRepo {
    /// Create a new tax-rate repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Find the most specific active tax rate for a country/region pair.
    ///
    /// A region-specific row wins over a country-wide row. Both
    /// `country_code` and `region_code` (when provided) are matched
    /// case-insensitively.
    pub async fn find_by_country(
        &self,
        country_code: &str,
        region: Option<&str>,
    ) -> Result<Option<TaxRateRow>, sqlx::Error> {
        let country = country_code.trim().to_uppercase();
        match region {
            Some(region) if !region.trim().is_empty() => {
                let region_upper = region.trim().to_uppercase();
                let query = format!(
                    r"SELECT {TAX_COLUMNS} FROM tax_rates
                      WHERE is_active = true
                        AND country_code = $1
                        AND region_code IS NOT DISTINCT FROM $2
                      ORDER BY region_code NULLS LAST
                      LIMIT 1"
                );
                sqlx::query_as::<_, TaxRateRow>(&query)
                    .bind(country)
                    .bind(region_upper)
                    .fetch_optional(&self.pool)
                    .await
            }
            _ => {
                let query = format!(
                    r"SELECT {TAX_COLUMNS} FROM tax_rates
                      WHERE is_active = true AND country_code = $1
                      ORDER BY region_code NULLS LAST
                      LIMIT 1"
                );
                sqlx::query_as::<_, TaxRateRow>(&query)
                    .bind(country)
                    .fetch_optional(&self.pool)
                    .await
            }
        }
    }

    /// List every tax rate, most recently created first.
    pub async fn list_all(&self) -> Result<Vec<TaxRateRow>, sqlx::Error> {
        let query = format!(
            r"SELECT {TAX_COLUMNS} FROM tax_rates ORDER BY country_code, region_code NULLS LAST"
        );
        sqlx::query_as::<_, TaxRateRow>(&query)
            .fetch_all(&self.pool)
            .await
    }

    /// Upsert a tax rate on the `(country_code, region_code)` unique key.
    pub async fn upsert(&self, input: UpsertTaxRate) -> Result<TaxRateRow, sqlx::Error> {
        let country = input.country_code.trim().to_uppercase();
        let region = input
            .region_code
            .as_ref()
            .map(|r| r.trim().to_uppercase())
            .filter(|r| !r.is_empty());
        let query = format!(
            r"INSERT INTO tax_rates
                  (country_code, region_code, rate, tax_type, display_name, threshold, is_active)
               VALUES ($1, $2, $3, $4, $5, $6, $7)
               ON CONFLICT (country_code, region_code) DO UPDATE SET
                  rate         = EXCLUDED.rate,
                  tax_type     = EXCLUDED.tax_type,
                  display_name = EXCLUDED.display_name,
                  threshold    = EXCLUDED.threshold,
                  is_active    = EXCLUDED.is_active
               RETURNING {TAX_COLUMNS}"
        );
        sqlx::query_as::<_, TaxRateRow>(&query)
            .bind(country)
            .bind(region)
            .bind(input.rate)
            .bind(input.tax_type)
            .bind(input.display_name)
            .bind(input.threshold)
            .bind(input.is_active)
            .fetch_one(&self.pool)
            .await
    }
}

// ── Tax calculation logic ───────────────────────────────────────────

/// Result of a tax calculation for a prospective order.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaxCalculation {
    /// The decimal tax rate applied (e.g. `0.2000` = 20%).
    pub tax_rate: Decimal,
    /// Machine-readable tax type: `vat`, `sales_tax`, `gst`, `none`.
    pub tax_type: String,
    /// Human-readable label for receipts/invoices (e.g. `VAT`, `MwSt`).
    pub display_name: String,
    /// The monetary tax amount on the taxable base.
    pub tax_amount: Decimal,
    /// The base the tax was computed on (typically the subtotal).
    pub taxable_amount: Decimal,
    /// `true` when the sale is an export outside the tax jurisdiction.
    pub is_zero_rated: bool,
    /// The buyer's country code (upper-cased).
    pub country_code: String,
}

/// EU member-state ISO-3166-1 alpha-2 codes (used for the OSS rule).
const EU_COUNTRY_CODES: &[&str] = &[
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV",
    "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE",
];

/// Whether a country code is an EU member state.
fn is_eu(country_code: &str) -> bool {
    EU_COUNTRY_CODES.contains(&country_code)
}

/// Compute tax for a prospective order.
///
/// Jurisdiction rules:
/// - Buyer outside EU/UK + seller in EU/UK → zero-rated export.
/// - Buyer in EU (OSS) → buyer's country rate applies.
/// - Buyer == seller country → that country's rate applies.
/// - No rate row found → falls back to a zero-rated result.
#[allow(clippy::too_many_arguments)]
pub fn calculate_tax(
    subtotal: Decimal,
    shipping_address_country: &str,
    seller_country: &str,
    tax_rate_row: Option<&TaxRateRow>,
) -> TaxCalculation {
    let buyer = shipping_address_country.trim().to_uppercase();
    let seller = seller_country.trim().to_uppercase();

    let buyer_in_eu = is_eu(&buyer);
    let seller_in_eu = is_eu(&seller);
    let seller_is_uk = seller == "GB";

    // Export: seller in EU/UK but buyer is outside both EU and UK.
    let is_export = (seller_in_eu || seller_is_uk) && !buyer_in_eu && buyer != "GB";

    if is_export {
        return TaxCalculation {
            tax_rate: Decimal::ZERO,
            tax_type: "none".to_string(),
            display_name: "Zero-rated export".to_string(),
            tax_amount: Decimal::ZERO,
            taxable_amount: subtotal,
            is_zero_rated: true,
            country_code: buyer,
        };
    }

    let Some(rate_row) = tax_rate_row else {
        // No configured rate — treat as zero-rated but not an export.
        return TaxCalculation {
            tax_rate: Decimal::ZERO,
            tax_type: "none".to_string(),
            display_name: "Tax".to_string(),
            tax_amount: Decimal::ZERO,
            taxable_amount: subtotal,
            is_zero_rated: false,
            country_code: buyer,
        };
    };

    let tax_amount = subtotal * rate_row.rate;

    TaxCalculation {
        tax_rate: rate_row.rate,
        tax_type: rate_row.tax_type.clone(),
        display_name: rate_row.display_name.clone(),
        tax_amount,
        taxable_amount: subtotal,
        is_zero_rated: rate_row.rate.is_zero(),
        country_code: buyer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(country: &str, rate: i64, scale: u32, tax_type: &str, name: &str) -> TaxRateRow {
        TaxRateRow {
            id: Uuid::new_v4(),
            country_code: country.into(),
            region_code: None,
            rate: Decimal::new(rate, scale),
            tax_type: tax_type.into(),
            display_name: name.into(),
            threshold: None,
            is_active: true,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn domestic_sale_applies_rate() {
        let r = row("GB", 20, 2, "vat", "VAT");
        let calc = calculate_tax(Decimal::new(1000, 2), "GB", "GB", Some(&r));
        assert!(!calc.is_zero_rated);
        assert_eq!(calc.tax_rate, Decimal::new(20, 2));
        assert_eq!(calc.tax_amount, Decimal::new(200, 2));
        assert_eq!(calc.tax_type, "vat");
        assert_eq!(calc.display_name, "VAT");
    }

    #[test]
    fn eu_oss_uses_buyer_rate() {
        let r = row("DE", 19, 2, "vat", "MwSt");
        let calc = calculate_tax(Decimal::new(1000, 2), "DE", "GB", Some(&r));
        assert!(!calc.is_zero_rated);
        assert_eq!(calc.tax_rate, Decimal::new(19, 2));
        assert_eq!(calc.tax_amount, Decimal::new(190, 2));
        assert_eq!(calc.country_code, "DE");
    }

    #[test]
    fn export_outside_eu_is_zero_rated() {
        let r = row("GB", 20, 2, "vat", "VAT");
        let calc = calculate_tax(Decimal::new(1000, 2), "US", "GB", Some(&r));
        assert!(calc.is_zero_rated);
        assert_eq!(calc.tax_amount, Decimal::ZERO);
        assert_eq!(calc.tax_type, "none");
        assert_eq!(calc.country_code, "US");
    }

    #[test]
    fn missing_rate_row_is_zero() {
        let calc = calculate_tax(Decimal::new(1000, 2), "GB", "GB", None);
        assert!(!calc.is_zero_rated);
        assert_eq!(calc.tax_amount, Decimal::ZERO);
    }

    #[test]
    fn zero_rate_row_is_zero_rated() {
        let r = row("US", 0, 4, "sales_tax", "Sales Tax");
        let calc = calculate_tax(Decimal::new(1000, 2), "US", "US", Some(&r));
        assert!(calc.is_zero_rated);
        assert_eq!(calc.tax_amount, Decimal::ZERO);
    }

    #[test]
    fn is_eu_recognises_members() {
        assert!(is_eu("DE"));
        assert!(is_eu("FR"));
        assert!(is_eu("IE"));
        assert!(!is_eu("GB"));
        assert!(!is_eu("US"));
    }

    #[test]
    fn country_codes_are_normalised() {
        let r = row("GB", 20, 2, "vat", "VAT");
        let calc = calculate_tax(Decimal::new(1000, 2), "gb", "gb", Some(&r));
        assert_eq!(calc.country_code, "GB");
        assert_eq!(calc.tax_amount, Decimal::new(200, 2));
    }
}
