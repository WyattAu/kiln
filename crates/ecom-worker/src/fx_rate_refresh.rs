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
//! NOTE: Render's egress blocks direct ECB access, so the worker fetches via
//! the Cloudflare-fronted Frankfurter mirror first and falls back to the
//! direct ECB SDMX endpoint (which works in CI / local networks).

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use ecom_db::repositories::fx_rates_repo::{FxRatesRepo, NewFxRateRow};
use rust_decimal::Decimal;
use sqlx::PgPool;
use tokio::time;

/// Shared HTTP client with an 8-second timeout for exchange rate API calls.
///
/// A timeout is mandatory: Render's egress can blackhole connections to hosts
/// it blocks (see `ecom-http::exchange_rates`), and an untimed `reqwest::get`
/// would hang the worker's tick indefinitely.
static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .expect("Failed to create HTTP client")
});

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
            Ok((source, rates)) => {
                let quotes = rates.len();
                for (quote, rate) in rates {
                    repo.upsert(&NewFxRateRow {
                        source: &source,
                        base_currency: "GBP",
                        quote_currency: &quote,
                        rate,
                        as_of: today,
                    })
                    .await
                    .context("upsert ECB rate")?;
                }
                tracing::info!(source = %source, quotes, "FX rates upserted");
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

/// Fetch GBP→{EUR,USD,SEK} rates from the ECB reference feed.
///
/// Returns `(source, (quote, rate))` pairs where `rate` is units of quote per
/// 1 GBP. `source` records which feed actually succeeded, so operators can
/// tell a live ECB fetch apart from a proxy fallback in `fx_rates_snapshot`.
///
/// Source chain:
/// 1. `frankfurter.dev` — ECB reference-rate mirror behind Cloudflare, one
///    JSON call for all three currencies. Reachable from Render, whose egress
///    blocks direct ECB (see `ecom-http::exchange_rates`).
/// 2. Direct ECB SDMX REST API (works in CI / local networks).
///
/// On total failure the caller writes static fallback rates.
async fn fetch_ecb_gbp_rates() -> Result<(String, Vec<(String, Decimal)>)> {
    match fetch_frankfurter_gbp_rates().await {
        Ok(rates) => Ok(("ecb_frankfurter".to_string(), rates)),
        Err(e) => {
            tracing::warn!(error = %e, "frankfurter fetch failed, trying direct ECB");
            let rates = fetch_ecb_sdmx_gbp_rates().await?;
            Ok(("ecb_14:15".to_string(), rates))
        }
    }
}

/// Fetch GBP→{EUR,USD,SEK} from the Frankfurter API (ECB reference rates,
/// GBP base, single call).
async fn fetch_frankfurter_gbp_rates() -> Result<Vec<(String, Decimal)>> {
    let url = "https://api.frankfurter.dev/v1/latest?base=GBP&symbols=EUR,USD,SEK";
    let body = HTTP_CLIENT
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json::<serde_json::Value>()
        .await?;

    let rates = body
        .get("rates")
        .context("frankfurter response missing `rates`")?;

    let mut out = Vec::with_capacity(3);
    for cur in ["EUR", "USD", "SEK"] {
        let raw = rates
            .get(cur)
            .and_then(serde_json::Value::as_f64)
            .with_context(|| format!("frankfurter missing rate for {cur}"))?;
        let rate = Decimal::from_f64_retain(raw)
            .with_context(|| format!("frankfurter rate out of range for {cur}"))?;
        out.push((cur.to_string(), rate.round_dp(6)));
    }
    Ok(out)
}

/// Fetch GBP→{EUR,USD,SEK} from the ECB SDMX REST API directly.
///
/// The ECB publishes reference rates with EUR as the base. We fetch the
/// EUR-denominated series for USD/SEK plus the GBP/EUR cross, then pivot:
/// `GBP→quote = (quote per EUR) / (GBP per EUR)`.
///
/// Returns `(quote, rate)` pairs where `rate` is units of quote per 1 GBP.
async fn fetch_ecb_sdmx_gbp_rates() -> Result<Vec<(String, Decimal)>> {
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
    let body = HTTP_CLIENT
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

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

    #[test]
    fn parses_rates_from_real_frankfurter_payload() {
        // Captured verbatim from api.frankfurter.dev (2026-08-07).
        let payload = serde_json::json!({
            "amount": 1.0,
            "base": "GBP",
            "date": "2026-08-06",
            "rates": { "EUR": 1.1668, "SEK": 12.746, "USD": 1.3467 }
        });
        let rates = payload.get("rates").unwrap();
        let eur = rates
            .get("EUR")
            .and_then(serde_json::Value::as_f64)
            .unwrap();
        let usd = rates
            .get("USD")
            .and_then(serde_json::Value::as_f64)
            .unwrap();
        let sek = rates
            .get("SEK")
            .and_then(serde_json::Value::as_f64)
            .unwrap();
        assert_eq!(
            Decimal::from_f64_retain(eur).unwrap().round_dp(6),
            Decimal::new(11668, 4)
        );
        assert_eq!(
            Decimal::from_f64_retain(usd).unwrap().round_dp(6),
            Decimal::new(13467, 4)
        );
        assert_eq!(
            Decimal::from_f64_retain(sek).unwrap().round_dp(6),
            Decimal::new(12746, 3)
        );
    }
}
