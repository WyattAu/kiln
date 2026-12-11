//! Public batch lookup endpoint.
//!
//! Lets customers verify their products by typing a batch number on the website.
//! No authentication required.

use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Serialize;

use crate::state::AppState;

/// `GET /api/v1/batches/lookup/{batch_number}` — public batch verification.
///
/// Returns batch details + product info + COA URLs for a given batch number.
pub async fn lookup_batch(
    State(state): State<AppState>,
    Path(batch_number): Path<String>,
) -> Result<Json<ApiResponse<BatchLookupResponse>>, CoreError> {
    let row = state
        .batch_repo()
        .find_by_batch_number(&batch_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Batch not found".into()))?;

    Ok(Json(ApiResponse::ok(BatchLookupResponse::from(row))))
}

/// Response payload for the batch lookup endpoint.
#[derive(Debug, Serialize)]
pub struct BatchLookupResponse {
    /// Batch number.
    pub batch_number: String,
    /// Product display name.
    pub product_name: String,
    /// Variant display name.
    pub variant_name: String,
    /// Manufacturing date (ISO 8601).
    pub manufacturing_date: Option<String>,
    /// Expiry date (ISO 8601).
    pub expiry_date: Option<String>,
    /// HPLC assay purity value, when published (e.g. 99.2 = 99.2%).
    pub purity: Option<rust_decimal::Decimal>,
    /// Purity analysis certificate URL.
    pub purity_coa_url: Option<String>,
    /// Heavy metals analysis certificate URL.
    pub heavy_metals_coa_url: Option<String>,
    /// Endotoxin analysis certificate URL.
    pub endotoxin_coa_url: Option<String>,
    /// Batch status.
    pub status: String,
}

impl From<ecom_db::repositories::batch_repo::BatchLookupRow> for BatchLookupResponse {
    fn from(row: ecom_db::repositories::batch_repo::BatchLookupRow) -> Self {
        Self {
            batch_number: row.batch_number,
            product_name: row.product_name,
            variant_name: row.variant_name,
            manufacturing_date: row
                .manufacturing_date
                .map(|d| d.format("%Y-%m-%d").to_string()),
            expiry_date: row.expiry_date.map(|d| d.format("%Y-%m-%d").to_string()),
            purity: row.purity,
            purity_coa_url: row.purity_coa_url,
            heavy_metals_coa_url: row.heavy_metals_coa_url,
            endotoxin_coa_url: row.endotoxin_coa_url,
            status: row.status,
        }
    }
}
