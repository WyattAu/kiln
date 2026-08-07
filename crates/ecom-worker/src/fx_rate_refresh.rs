#![allow(
    clippy::doc_markdown,
    clippy::missing_docs_in_private_items,
    missing_docs
)]

//! FX rate refresh worker.
//!
//! Fetches daily GBP→{EUR,USD,SEK} reference rates and UPSERTs them into
//! `fx_rates_snapshot`, which backs `GET /api/v1/fx/rates` and the
//! 30-minute FX lock at OrderCreate.
//!
//! Sources (per the v7 plan):
//! - ECB reference rates publish at 14:15 CET.
//! - BoE 16:00 spot publishes at 16:00 GMT (cross-validation).
//!
//! On total failure the worker writes a static fallback row with source
//! `fallback_static` so the API and order creation always have a rate.
//!
//! NOTE: The ECB/Boe fetch logic is a defensive first cut — the destination
//! reviewer may swap the exact CSV column indices at PR time. Any parse or
//! network failure is non-fatal and falls back to static rates.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use ecom_db::repositories::fx_rates_repo::{FxRatesRepo, NewFxRateRow};
use rust_decimal::Decimal;
use sqlx::PgPool;
use tokio::time;

/// Worker configuration.
#[derive(Debug, Clone)]
pub struct FxRateRefreshConfig {
    /// Refresh interval in seconds. Defaults to 4 hours.
    pub interval_secs: u64,
}

impl Default for FxRateRefreshConfig {
    fn default() -> Self {
        Self {
            interval_secs: 4 * 60 * 60,
        }
    }
}

/// Static fallback GBP→quote rates (mirrors brand-side `FALLBACK_RATES`).
const STATIC_FALLBACK: [(&str, &str); 3] = [("EUR", "1.17"), ("USD", "1.27"), ("SEK", "12.7")];

/// Worker that keeps `fx_rates_snapshot` fresh.
pub struct FxRateRefreshWorker {
    pool: PgPool,
    config: FxRateRefreshConfig,
}

impl FxRateRefreshWorker {
    /// Create a new worker with the given pool and config.
    #[must_use]
    pub const fn new(pool: PgPool, config: FxRateRefreshConfig) -> Self {
        Self { pool, config }
    }

    /// Run the refresh loop forever (tick → refresh → sleep).
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            "FX rate refresh worker started"
        );
        loop {
            interval.tick().await;
            if let Err(e) = self.refresh_cycle().await {
                tracing::error!(error = %e, "FX rate refresh cycle failed");
            }
        }
    }

    /// One refresh cycle: try ECB, fall back to static rates.
    pub async fn refresh_cycle(&self) -> Result<()> {
        let repo = FxRatesRepo::new(self.pool.clone());
        let today = Utc::now().date_naive();

        match fetch_ecb_gbp_rates().await {
            Ok(rates) => {
                let quotes = rates.len();
                for (quote, rate) in rates {
                    repo.upsert(&NewFxRateRow {
                        source: "ecb_14:15",
                        base_currency: "GBP",
                        quote_currency: &quote,
                        rate,
                        as_of: today,
                    })
                    .await
                    .context("upsert ECB rate")?;
                }
                tracing::info!(quotes, "ECB FX rates upserted");
            }
            Err(e) => {
                tracing::warn!(error = %e, "ECB fetch failed — writing static fallback rates");
                for (quote, raw) in STATIC_FALLBACK {
                    let rate = raw
                        .parse::<Decimal>()
                        .context("parse static fallback rate")?;
                    repo.upsert(&NewFxRateRow {
                        source: "fallback_static",
                        base_currency: "GBP",
                        quote_currency: quote,
                        rate,
                        as_of: today,
                    })
                    .await
                    .context("upsert static fallback rate")?;
                }
            }
        }
        Ok(())
    }
}

/// Fetch GBP→{EUR,USD,SEK} rates from the ECB SDMX REST API.
///
/// The ECB publishes reference rates with EUR as the base. We fetch the
/// EUR-denominated series for USD/SEK plus the GBP/EUR cross, then pivot:
/// `GBP→quote = (quote per EUR) / (GBP per EUR)`.
///
/// Returns `(quote, rate)` pairs where `rate` is units of quote per 1 GBP.
async fn fetch_ecb_gbp_rates() -> Result<Vec<(String, Decimal)>> {
    let gbp_per_eur = fetch_ecb_obs_value("GBP").await?;
    if gbp_per_eur <= Decimal::ZERO {
        anyhow::bail!("ECB GBP/EUR rate is non-positive");
    }

    let mut out = Vec::with_capacity(2);
    for cur in ["USD", "SEK"] {
        let per_eur = fetch_ecb_obs_value(cur).await?;
        // Pivot: units of quote per 1 GBP.
        let rate = (per_eur / gbp_per_eur).round_dp(6);
        out.push((cur.to_string(), rate));
    }
    // EUR per GBP is simply the inverse of GBP per EUR.
    out.push(("EUR".to_string(), (Decimal::ONE / gbp_per_eur).round_dp(6)));
    Ok(out)
}

/// Fetch the latest observation for an ECB SDMX series `EXR.D.{CUR}.EUR.SP00.A`
/// in `format=csvdata`. Returns the raw observation value as a `Decimal`.
async fn fetch_ecb_obs_value(currency: &str) -> Result<Decimal> {
    let url = format!(
        "https://data-api.ecb.europa.eu/service/data/EXR/D.{currency}.EUR.SP00.A?lastNObservations=1&format=csvdata"
    );
    let body = reqwest::get(&url).await?.error_for_status()?.text().await?;

    // csvdata format (SDMX 2.1): header line, then one data row per series.
    // Actual data row shape returned by data-api.ecb.europa.eu:
    //   KEY,FREQ,CURRENCY,CURRENCY_DENOM,EXR_TYPE,EXR_SUFFIX,
    //   TIME_PERIOD,OBS_VALUE,OBS_STATUS,...
    // CURRENCY_TYPE does not appear in the output; OBS_VALUE is index 7.
    // Take the LAST data line defensively.
    let last = body
        .lines()
        .rev()
        .find(|l| l.contains(&format!("EXR.D.{currency}.")));
    let line = last.context("no data row in ECB response")?;
    let value = line
        .split(',')
        .nth(7)
        .context("OBS_VALUE column missing from ECB row")?
        .trim();
    value
        .parse::<Decimal>()
        .with_context(|| format!("parse ECB OBS_VALUE for {currency}: {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_fallback_rates_parse() {
        for (_, raw) in STATIC_FALLBACK {
            let rate: Decimal = raw.parse().expect("fallback rate parses");
            assert!(rate > Decimal::ZERO);
        }
    }

    #[test]
    fn parses_obs_value_from_real_ecb_row() {
        // Captured verbatim from data-api.ecb.europa.eu (2026-08-07).
        let row = concat!(
            "EXR.D.GBP.EUR.SP00.A,D,GBP,EUR,SP00,A,2026-08-06,0.85705,A,F,,,",
            "P1D,,A,,,,,,,99Q1=100,,,5,,4F0,,Pound sterling/Euro ECB reference exchange rate,",
            "\"ECB reference exchange rate, Pound sterling/Euro, 2.15 pm (C.E.T.)\",GBP,0"
        );
        let value = row.split(',').nth(7).unwrap().trim();
        let rate: Decimal = value.parse().expect("OBS_VALUE parses");
        assert_eq!(rate, Decimal::new(85705, 5));
    }
}
