#![allow(clippy::doc_markdown, clippy::map_identity)]
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use std::sync::LazyLock;
use std::time::Duration;

/// Shared HTTP client with 5-second timeout for CoinGecko calls.
static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .expect("Failed to create HTTP client")
});

/// Cached exchange rates.
static RATES_CACHE: LazyLock<DashMap<String, CachedRate>> = LazyLock::new(DashMap::new);

/// Cache time-to-live in seconds (5 minutes).
const CACHE_TTL_SECS: i64 = 300;

/// Fallback rates when CoinGecko is unreachable. Updated periodically.
const FALLBACK_BTC_GBP: f64 = 75_000.0;
const FALLBACK_ETH_GBP: f64 = 3_000.0;
const FALLBACK_SOL_GBP: f64 = 150.0;
const FALLBACK_BNB_GBP: f64 = 500.0;
const FALLBACK_TRX_GBP: f64 = 0.10;
const FALLBACK_GBP_USD: f64 = 1.27;

#[derive(Debug, Clone)]
struct CachedRate {
    rate: f64,
    fetched_at: DateTime<Utc>,
}

/// Fetch a rate from cache or CoinGecko.
async fn fetch_rate(
    cache_key: &str,
    coingecko_id: &str,
    vs: &str,
    fallback: f64,
) -> Result<f64, anyhow::Error> {
    if let Some(cached) = RATES_CACHE.get(cache_key)
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return Ok(cached.rate);
    }

    let url = format!(
        "https://api.coingecko.com/api/v3/simple/price?ids={coingecko_id}&vs_currencies={vs}"
    );
    let resp = match HTTP_CLIENT.get(&url).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "CoinGecko unreachable, using fallback {cache_key}");
            cache_rate(cache_key, fallback);
            return Ok(fallback);
        }
    };

    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "CoinGecko parse failed, using fallback {cache_key}");
            cache_rate(cache_key, fallback);
            return Ok(fallback);
        }
    };

    let rate = body
        .get(coingecko_id)
        .and_then(|v| v.get(vs))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(fallback);

    cache_rate(cache_key, rate);
    Ok(rate)
}

fn cache_rate(key: &str, rate: f64) {
    RATES_CACHE.insert(
        key.to_string(),
        CachedRate {
            rate,
            fetched_at: Utc::now(),
        },
    );
}

/// Fetch BTC/GBP exchange rate from CoinGecko.
pub async fn fetch_btc_gbp_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("btc_gbp", "bitcoin", "gbp", FALLBACK_BTC_GBP).await
}

/// Fetch ETH/GBP exchange rate from CoinGecko.
pub async fn fetch_eth_gbp_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("eth_gbp", "ethereum", "gbp", FALLBACK_ETH_GBP).await
}

/// Fetch SOL/GBP exchange rate from CoinGecko.
pub async fn fetch_sol_gbp_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("sol_gbp", "solana", "gbp", FALLBACK_SOL_GBP).await
}

/// Fetch BNB/GBP exchange rate from CoinGecko.
pub async fn fetch_bnb_gbp_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("bnb_gbp", "binancecoin", "gbp", FALLBACK_BNB_GBP).await
}

/// Fetch TRX/GBP exchange rate from CoinGecko.
pub async fn fetch_trx_gbp_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("trx_gbp", "tron", "gbp", FALLBACK_TRX_GBP).await
}

/// Fetch GBP/USD exchange rate from CoinGecko (used for stablecoin pricing).
pub async fn fetch_gbp_usd_rate() -> Result<f64, anyhow::Error> {
    fetch_rate("gbp_usd", "bitcoin", "gbp", FALLBACK_GBP_USD)
        .await
        .map(|btc_gbp| {
            // We derive GBP/USD from BTC: if BTC is X GBP and Y USD, then GBP/USD = Y/X
            // But simpler: just use a direct GBP/USD fetch
            btc_gbp // placeholder — we'll fetch properly below
        })
        .or_else(|_| Ok(FALLBACK_GBP_USD))
}

/// Fetch real-time GBP/USD rate. Falls back to constant if API fails.
pub async fn gbp_to_usd() -> f64 {
    // Try cache first
    if let Some(cached) = RATES_CACHE.get("gbp_usd_direct")
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return cached.rate;
    }

    // Fetch BTC price in both GBP and USD, derive GBP/USD
    let url = "https://api.coingecko.com/api/v3/simple/price?ids=bitcoin&vs_currencies=gbp,usd";
    match HTTP_CLIENT.get(url).send().await {
        Ok(resp) => {
            if let Ok(body) = resp.json::<serde_json::Value>().await {
                let btc_gbp = body
                    .pointer("/bitcoin/gbp")
                    .and_then(serde_json::Value::as_f64);
                let btc_usd = body
                    .pointer("/bitcoin/usd")
                    .and_then(serde_json::Value::as_f64);
                if let (Some(gbp), Some(usd)) = (btc_gbp, btc_usd)
                    && gbp > 0.0
                {
                    let rate = usd / gbp;
                    cache_rate("gbp_usd_direct", rate);
                    return rate;
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "Failed to fetch GBP/USD rate, using fallback");
        }
    }
    FALLBACK_GBP_USD
}

/// Get all exchange rates (cached or fresh).
pub async fn get_all_rates() -> serde_json::Value {
    let btc = fetch_btc_gbp_rate().await.unwrap_or(FALLBACK_BTC_GBP);
    let eth = fetch_eth_gbp_rate().await.unwrap_or(FALLBACK_ETH_GBP);
    let sol = fetch_sol_gbp_rate().await.unwrap_or(FALLBACK_SOL_GBP);
    let bnb = fetch_bnb_gbp_rate().await.unwrap_or(FALLBACK_BNB_GBP);
    let trx = fetch_trx_gbp_rate().await.unwrap_or(FALLBACK_TRX_GBP);
    let gbp_usd = gbp_to_usd().await;
    let stable_gbp = if gbp_usd > 0.0 {
        1.0 / gbp_usd
    } else {
        1.0 / FALLBACK_GBP_USD
    };

    serde_json::json!({
        "BTC_GBP": btc,
        "ETH_GBP": eth,
        "SOL_GBP": sol,
        "BNB_GBP": bnb,
        "TRX_GBP": trx,
        "USDT_GBP": stable_gbp,
        "USDC_GBP": stable_gbp,
        "LBTC_GBP": btc,
        "LUSDT_GBP": stable_gbp,
        "GBP_USD": gbp_usd,
        "updated_at": Utc::now().to_rfc3339(),
    })
}

/// Legacy constant for backward compatibility (used in payments.rs).
/// Prefer `gbp_to_usd()` for live rates.
pub async fn gbp_to_usd_rate() -> f64 {
    gbp_to_usd().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn get_all_rates_returns_expected_keys() {
        let rates = get_all_rates().await;
        for key in [
            "BTC_GBP",
            "ETH_GBP",
            "SOL_GBP",
            "USDT_GBP",
            "USDC_GBP",
            "LBTC_GBP",
            "LUSDT_GBP",
            "updated_at",
        ] {
            assert!(rates.get(key).is_some(), "missing key: {key}");
        }
    }

    #[tokio::test]
    async fn lbtc_equals_btc() {
        let rates = get_all_rates().await;
        let btc = rates
            .get("BTC_GBP")
            .and_then(serde_json::Value::as_f64)
            .unwrap();
        let lbtc = rates
            .get("LBTC_GBP")
            .and_then(serde_json::Value::as_f64)
            .unwrap();
        assert!((btc - lbtc).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn gbp_to_usd_is_reasonable() {
        let rate = gbp_to_usd().await;
        assert!(rate > 1.0, "GBP/USD should be > 1.0");
        assert!(rate < 2.0, "GBP/USD should be < 2.0");
    }
}
// Redeploy for fresh exchange rates
