//! FX rate endpoints for the v7 multi-currency plan.
//!
//! - `GET /api/v1/fx/rates` — today's GBP→quote reference rates for all
//!   `FX_DISPLAY_CURRENCIES` from `fx_rates_snapshot` (populated by the
//!   `fx_rate_refresh` worker).
//! - `POST /api/v1/orders/preview` — preview the display total + FX lock
//!   that `POST /orders` will persist at `OrderCreate`.
//!
//! No money arithmetic happens in `f64` — the only `f64` in the response is
//! a display-only transport conversion of the persisted `Decimal` rate.

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use ecom_core::fx::{FX_DEFAULT_SOURCE, FX_DISPLAY_CURRENCIES, FX_LOCK_WINDOW_SECONDS};
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// Response shape for `GET /api/v1/fx/rates`.
#[derive(Debug, Serialize)]
pub struct FxRatesResponse {
    /// Always `GBP`.
    pub base: String,
    /// Business date of the snapshot (ISO date).
    pub as_of: String,
    /// Rate-source identifier, e.g. `ecb_14:15+boe_16:00`.
    pub source: String,
    /// GBP→quote display rates (transport-only conversion from Decimal).
    pub rates: HashMap<String, f64>,
    /// When the snapshot was fetched.
    pub fetched_at: DateTime<Utc>,
}

/// Request body for `POST /api/v1/orders/preview`.
#[derive(Debug, Deserialize)]
pub struct PreviewOrderRequest {
    /// GBP order total (what the engine actually settles).
    pub gbp_total: Decimal,
    /// Customer's chosen display currency (one of `FX_DISPLAY_CURRENCIES`).
    pub chosen_display_currency: String,
}

/// Response for `POST /api/v1/orders/preview`.
#[derive(Debug, Serialize)]
pub struct PreviewOrderResponse {
    /// Converted display total in the chosen currency.
    pub display_total: Decimal,
    /// Locked GBP→display rate.
    pub fx_rate_locked: Decimal,
    /// When the rate was locked.
    pub fx_rate_locked_at: DateTime<Utc>,
    /// When the 30-minute lock expires.
    pub fx_rate_lock_expires_at: DateTime<Utc>,
    /// Rate-source identifier.
    pub fx_rate_source: String,
}

/// `GET /api/v1/fx/rates` — today's snapshot for the public API.
pub async fn get_fx_rates(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<FxRatesResponse>>, CoreError> {
    let rows = state.fx_rates_repo().list_today().await?;
    let as_of = rows
        .iter()
        .map(|r| r.as_of)
        .max()
        .unwrap_or_else(|| Utc::now().date_naive())
        .to_string();

    let rates = rows
        .iter()
        .map(|r| (r.quote_currency.clone(), r.rate.try_into().unwrap_or(0.0)))
        .collect();

    let mut sources: Vec<&str> = rows.iter().map(|r| r.source.as_str()).collect();
    sources.sort_unstable();
    sources.dedup();
    let source = if sources.is_empty() {
        FX_DEFAULT_SOURCE.to_string()
    } else {
        sources.join("+")
    };

    Ok(Json(ApiResponse::ok(FxRatesResponse {
        base: "GBP".to_string(),
        as_of,
        source,
        rates,
        fetched_at: Utc::now(),
    })))
}

/// `POST /api/v1/orders/preview` — compute the display total + FX lock that
/// `create_order` will persist. Read-only; no drift check at preview time.
pub async fn preview_order(
    State(state): State<AppState>,
    Json(req): Json<PreviewOrderRequest>,
) -> Result<Json<ApiResponse<PreviewOrderResponse>>, CoreError> {
    let currency = req.chosen_display_currency.trim().to_uppercase();
    if !FX_DISPLAY_CURRENCIES.contains(&currency.as_str()) {
        return Err(CoreError::Validation(format!(
            "Unsupported display currency: {currency}"
        )));
    }

    let now = Utc::now();
    let (display_total, fx_rate_locked, fx_rate_locked_at, fx_rate_source) = match currency.as_str()
    {
        "GBP" => (
            req.gbp_total,
            Decimal::ONE,
            now,
            FX_DEFAULT_SOURCE.to_string(),
        ),
        cur => {
            let snapshot = state
                .fx_rates_repo()
                .find_today(cur)
                .await?
                .ok_or_else(|| {
                    CoreError::Validation(format!(
                        "No FX rate available for {cur} today. Please try again later."
                    ))
                })?;
            (
                (req.gbp_total * snapshot.rate).round_dp(2),
                snapshot.rate,
                snapshot.fetched_at,
                snapshot.source,
            )
        }
    };

    Ok(Json(ApiResponse::ok(PreviewOrderResponse {
        display_total,
        fx_rate_locked,
        fx_rate_locked_at,
        fx_rate_lock_expires_at: now + chrono::Duration::seconds(FX_LOCK_WINDOW_SECONDS),
        fx_rate_source,
    })))
}
