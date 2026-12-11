//! Tax calculation routes.
//!
//! Public:
//! - `POST /api/v1/tax/calculate` — compute tax for a prospective order.
//!
//! Admin (require admin/manager):
//! - `GET /api/v1/admin/tax-rates` — list all rates.
//! - `PUT  /api/v1/admin/tax-rates/{country_code}` — upsert a rate.

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::tax_repo::{TaxCalculation, TaxRateRow, UpsertTaxRate, calculate_tax};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// ISO-3166-1 alpha-2 seller country code for this platform.
const SELLER_COUNTRY: &str = "GB";

/// Allowed tax types for the upsert endpoint.
const VALID_TAX_TYPES: &[&str] = &["vat", "sales_tax", "gst", "none"];

/// Request body for `POST /api/v1/tax/calculate`.
#[derive(Debug, Deserialize)]
pub struct CalculateTaxRequest {
    pub country_code: String,
    pub region: Option<String>,
    pub subtotal: Decimal,
}

/// Public-facing tax response (omits the taxable base).
#[derive(Debug, Serialize)]
pub struct TaxCalculationResponse {
    pub tax_rate: Decimal,
    pub tax_amount: Decimal,
    pub display_name: String,
    pub is_zero_rated: bool,
}

/// POST /api/v1/tax/calculate — compute tax for a prospective order.
pub async fn calculate_tax_route(
    State(state): State<AppState>,
    Json(body): Json<CalculateTaxRequest>,
) -> Result<Json<ApiResponse<TaxCalculationResponse>>, CoreError> {
    if body.country_code.trim().is_empty() {
        return Err(CoreError::BadRequest("country_code is required".into()));
    }
    if body.subtotal < Decimal::ZERO {
        return Err(CoreError::BadRequest("subtotal cannot be negative".into()));
    }

    let tax_repo = state.tax_repo();
    let rate_row = tax_repo
        .find_by_country(&body.country_code, body.region.as_deref())
        .await?;

    let calc: TaxCalculation = calculate_tax(
        body.subtotal,
        &body.country_code,
        SELLER_COUNTRY,
        rate_row.as_ref(),
    );

    Ok(Json(ApiResponse::ok(TaxCalculationResponse {
        tax_rate: calc.tax_rate,
        tax_amount: calc.tax_amount,
        display_name: calc.display_name,
        is_zero_rated: calc.is_zero_rated,
    })))
}

/// GET /api/v1/admin/tax-rates — list all configured tax rates.
pub async fn list_tax_rates(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<TaxRateRow>>>, CoreError> {
    let rates = state.tax_repo().list_all().await?;
    Ok(Json(ApiResponse::ok(rates)))
}

/// Request body for `PUT /api/v1/admin/tax-rates/{country_code}`.
///
/// The country (and optional region) key comes from the URL, so the body
/// only carries the mutable fields.
#[derive(Debug, Deserialize)]
pub struct UpsertTaxRateBody {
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

/// PUT /api/v1/admin/tax-rates/{country_code} — upsert a tax rate.
///
/// The country code is taken from the URL path (authoritative). The body
/// supplies the rate, type, display name, optional region, etc.
pub async fn upsert_tax_rate(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(country_code): Path<String>,
    Json(body): Json<UpsertTaxRateBody>,
) -> Result<Json<ApiResponse<TaxRateRow>>, CoreError> {
    if !VALID_TAX_TYPES.contains(&body.tax_type.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "Invalid tax_type. Must be one of: {}",
            VALID_TAX_TYPES.join(", ")
        )));
    }
    if body.rate < Decimal::ZERO || body.rate > Decimal::new(1, 0) {
        return Err(CoreError::BadRequest(
            "rate must be between 0.0 and 1.0".into(),
        ));
    }

    let input = UpsertTaxRate {
        country_code,
        region_code: body.region_code,
        rate: body.rate,
        tax_type: body.tax_type,
        display_name: body.display_name,
        threshold: body.threshold,
        is_active: body.is_active,
    };

    let row = state.tax_repo().upsert(input).await?;
    tracing::info!(
        country = %row.country_code,
        region = ?row.region_code,
        rate = %row.rate,
        "Tax rate upserted"
    );
    Ok(Json(ApiResponse::ok(row)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_tax_types_contains_expected() {
        assert!(VALID_TAX_TYPES.contains(&"vat"));
        assert!(VALID_TAX_TYPES.contains(&"sales_tax"));
        assert!(VALID_TAX_TYPES.contains(&"gst"));
        assert!(VALID_TAX_TYPES.contains(&"none"));
    }

    #[test]
    fn seller_country_is_gb() {
        assert_eq!(SELLER_COUNTRY, "GB");
    }
}
