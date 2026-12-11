#![allow(clippy::doc_markdown, clippy::map_identity)]
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use std::sync::LazyLock;
use std::time::Duration;

/// Shared HTTP client with 8-second timeout for exchange rate API calls.
static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .expect("Failed to create HTTP client")
});

/// Cached exchange rates.
static RATES_CACHE: LazyLock<DashMap<String, CachedRate>> = LazyLock::new(DashMap::new);

/// Cached all-rates response from CF Worker.
static ALL_RATES_CACHE: LazyLock<DashMap<String, CachedAllRates>> = LazyLock::new(DashMap::new);

/// Cache time-to-live in seconds (5 minutes).
const CACHE_TTL_SECS: i64 = 300;

/// Fallback rates when all exchange APIs are unreachable (Render blocks outbound crypto APIs).
/// Updated manually to realistic market values.
const FALLBACK_BTC_GBP: f64 = 48_900.0;
const FALLBACK_ETH_GBP: f64 = 1_460.0;
const FALLBACK_SOL_GBP: f64 = 57.0;
const FALLBACK_BNB_GBP: f64 = 267.0;
const FALLBACK_TRX_GBP: f64 = 0.027;
const FALLBACK_GBP_USD: f64 = 1.335;

#[derive(Debug, Clone)]
struct CachedRate {
    rate: f64,
    fetched_at: DateTime<Utc>,
    /// True when the rate is the hardcoded fallback (all live sources
    /// failed) — payment creation must fail closed on these.
    is_fallback: bool,
}

/// A quoted FX rate carrying its provenance (`Omni.Fx`'s shape): the
/// freshness flag travels WITH the value, so nothing can price from a
/// rate without knowing whether it is the hardcoded fallback.
///
/// This replaces the old process-global `is_fallback_rate` lookup, whose
/// cache-entry TTL could expire between fetching the rate and checking
/// the flag — structurally reopening the 24%-misprice window the flag
/// exists to close.
#[derive(Debug, Clone, Copy)]
pub struct FxQuote {
    /// The quoted rate.
    pub rate: f64,
    /// True when every live source failed and this is the hardcoded
    /// fallback. Fail closed on these for money paths.
    pub is_fallback: bool,
}

impl FxQuote {
    /// The rate, if it came from a live source. The fail-closed door:
    /// fallback quotes return `None`.
    #[must_use]
    pub fn checked(self) -> Option<f64> {
        (!self.is_fallback).then_some(self.rate)
    }
}

#[derive(Debug, Clone)]
struct CachedAllRates {
    rate_json: serde_json::Value,
    fetched_at: DateTime<Utc>,
}

/// Primary source: Cloudflare Worker proxy (works from any network).
/// Fallback: direct CoinGecko -> Binance -> Kraken -> hardcoded.
///
/// Each source sits behind its own circuit breaker: after 3 consecutive
/// failures the source is skipped instantly for 60 s (one trial request
/// after). Without this, one hung source stacks its full 8 s client
/// timeout onto EVERY quote — four degraded sources meant ~32 s before
/// the fail-closed fallback answered.
mod source_breakers {
    use crate::circuit_breaker::CircuitBreaker;
    use std::sync::OnceLock;

    struct Breakers {
        worker: CircuitBreaker,
        coingecko: CircuitBreaker,
        binance: CircuitBreaker,
        kraken: CircuitBreaker,
    }

    fn breakers() -> &'static Breakers {
        static B: OnceLock<Breakers> = OnceLock::new();
        B.get_or_init(|| {
            // FX sources are many-and-interchangeable: trip fast (3),
            // retry sooner than payment providers (60 s) — a source
            // blip should cost seconds, not minutes of mispriced
            // fallback quotes.
            let mk = || CircuitBreaker::new(3, std::time::Duration::from_mins(1));
            Breakers {
                worker: mk(),
                coingecko: mk(),
                binance: mk(),
                kraken: mk(),
            }
        })
    }

    /// Run `f` guarded by the named source's breaker: `None` when the
    /// circuit is open (skip the source entirely), the mapped result
    /// otherwise, recording the outcome.
    pub(super) async fn guarded<T>(
        source: &str,
        f: impl std::future::Future<Output = Result<T, anyhow::Error>>,
    ) -> Option<T> {
        let b = match source {
            "worker" => &breakers().worker,
            "coingecko" => &breakers().coingecko,
            "binance" => &breakers().binance,
            "kraken" => &breakers().kraken,
            _ => return None,
        };
        if !b.allow() {
            tracing::debug!(source, "fx source circuit open — skipping");
            return None;
        }
        match f.await {
            Ok(v) => {
                b.record_success();
                Some(v)
            }
            Err(e) => {
                b.record_failure();
                tracing::warn!(source, error = %e, "fx source failed");
                None
            }
        }
    }
}

async fn fetch_rate_from_worker() -> Result<serde_json::Value, anyhow::Error> {
    let url = "https://exchange-rates.kentresearch.workers.dev";
    let resp = HTTP_CLIENT.get(url).send().await?;
    let body: serde_json::Value = resp.json().await?;
    if body.get("success").and_then(serde_json::Value::as_bool) == Some(true) {
        Ok(body)
    } else {
        anyhow::bail!("Worker returned success=false")
    }
}

/// Fetch a rate from cache, CF Worker, CoinGecko, Binance, then Kraken.
/// The returned quote carries its provenance — `is_fallback` is true
/// only when every live source failed.
#[allow(clippy::too_many_arguments)]
async fn fetch_rate(
    cache_key: &str,
    worker_key: &str,
    coingecko_id: &str,
    vs: &str,
    binance_pair: &str,
    kraken_pair: Option<&str>,
    fallback: f64,
) -> Result<FxQuote, anyhow::Error> {
    if let Some(cached) = RATES_CACHE.get(cache_key)
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return Ok(FxQuote {
            rate: cached.rate,
            is_fallback: cached.is_fallback,
        });
    }

    // Source 1: CF Worker proxy (single Cloudflare endpoint, reachable from
    // every deployment — some networks/DNS stacks cannot reach the direct
    // crypto APIs at all).
    if let Some(worker_data) = source_breakers::guarded("worker", fetch_rate_from_worker()).await
        && let Some(rate) = worker_data
            .get("data")
            .and_then(|d| d.get(worker_key))
            .and_then(serde_json::Value::as_f64)
    {
        cache_rate(cache_key, rate);
        return Ok(FxQuote {
            rate,
            is_fallback: false,
        });
    }

    // Source 2: CoinGecko
    let url = format!(
        "https://api.coingecko.com/api/v3/simple/price?ids={coingecko_id}&vs_currencies={vs}"
    );
    let coingecko = source_breakers::guarded("coingecko", async move {
        let resp = HTTP_CLIENT.get(&url).send().await?;
        let body: serde_json::Value = resp.json().await?;
        body.get(coingecko_id)
            .and_then(|v| v.get(vs))
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| anyhow::anyhow!("CoinGecko body carried no rate"))
    })
    .await;
    if let Some(rate) = coingecko {
        cache_rate(cache_key, rate);
        return Ok(FxQuote {
            rate,
            is_fallback: false,
        });
    }

    // Source 3: Binance (no auth required for public ticker)
    let binance_url = format!("https://api.binance.com/api/v3/ticker/price?symbol={binance_pair}");
    let binance = source_breakers::guarded("binance", async move {
        let resp = HTTP_CLIENT.get(&binance_url).send().await?;
        let body: serde_json::Value = resp.json().await?;
        body.get("price")
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| anyhow::anyhow!("Binance body carried no price"))
    })
    .await;
    if let Some(rate) = binance {
        tracing::info!(cache_key, rate, "Binance rate fetched");
        cache_rate(cache_key, rate);
        return Ok(FxQuote {
            rate,
            is_fallback: false,
        });
    }

    // Source 4: Kraken (public API, no auth required)
    if let Some(pair) = kraken_pair {
        let kraken_url = format!("https://api.kraken.com/0/public/Ticker?pair={pair}");
        let kraken = source_breakers::guarded("kraken", async move {
            let resp = HTTP_CLIENT.get(&kraken_url).send().await?;
            let body: serde_json::Value = resp.json().await?;
            // Kraken returns result with the pair name as key
            body.get("result")
                .and_then(serde_json::Value::as_object)
                .and_then(|m| m.values().next())
                .and_then(|ticker| ticker.get("c").and_then(|c| c.get(0)))
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| anyhow::anyhow!("Kraken body carried no ticker"))
        })
        .await;
        if let Some(price) = kraken {
            tracing::info!(cache_key, price, "Kraken rate fetched");
            cache_rate(cache_key, price);
            return Ok(FxQuote {
                rate: price,
                is_fallback: false,
            });
        }
    }

    // Source 5: Hardcoded fallback
    tracing::warn!(cache_key, fallback, "All sources failed, using fallback");
    cache_rate_flagged(cache_key, fallback, true);
    Ok(FxQuote {
        rate: fallback,
        is_fallback: true,
    })
}

fn cache_rate(key: &str, rate: f64) {
    cache_rate_flagged(key, rate, false);
}

fn cache_rate_flagged(key: &str, rate: f64, is_fallback: bool) {
    RATES_CACHE.insert(
        key.to_string(),
        CachedRate {
            rate,
            fetched_at: Utc::now(),
            is_fallback,
        },
    );
}

// `is_fallback_rate` removed (cycle 7 iteration 5): the flag now
// travels with the quote (`FxQuote`), which removes the TTL race
// between fetching the rate and checking the flag. Consumers
// pattern-match on `FxQuote.is_fallback`.

/// Fetch BTC/GBP exchange rate.
pub async fn fetch_btc_gbp_rate() -> Result<FxQuote, anyhow::Error> {
    fetch_rate(
        "btc_gbp",
        "BTC_GBP",
        "bitcoin",
        "gbp",
        "BTCGBP",
        Some("XXBTZGBP"),
        FALLBACK_BTC_GBP,
    )
    .await
}

/// Fetch ETH/GBP exchange rate.
pub async fn fetch_eth_gbp_rate() -> Result<FxQuote, anyhow::Error> {
    fetch_rate(
        "eth_gbp",
        "ETH_GBP",
        "ethereum",
        "gbp",
        "ETHGBP",
        Some("XETHZGBP"),
        FALLBACK_ETH_GBP,
    )
    .await
}

/// Fetch SOL/GBP exchange rate.
pub async fn fetch_sol_gbp_rate() -> Result<FxQuote, anyhow::Error> {
    fetch_rate(
        "sol_gbp",
        "SOL_GBP",
        "solana",
        "gbp",
        "SOLGBP",
        Some("SOLGBP"),
        FALLBACK_SOL_GBP,
    )
    .await
}

/// Fetch BNB/GBP exchange rate.
pub async fn fetch_bnb_gbp_rate() -> Result<FxQuote, anyhow::Error> {
    fetch_rate(
        "bnb_gbp",
        "BNB_GBP",
        "binancecoin",
        "gbp",
        "BNBGBP",
        None,
        FALLBACK_BNB_GBP,
    )
    .await
}

/// Fetch TRX/GBP exchange rate.
/// TRXGBP doesn't exist on Binance, so we derive from TRXBTC * BTCGBP.
pub async fn fetch_trx_gbp_rate() -> Result<FxQuote, anyhow::Error> {
    if let Some(cached) = RATES_CACHE.get("trx_gbp")
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return Ok(FxQuote {
            rate: cached.rate,
            is_fallback: cached.is_fallback,
        });
    }

    // Source 1: CF Worker (reachable from every deployment)
    if let Ok(worker_data) = fetch_rate_from_worker().await
        && let Some(rate) = worker_data
            .get("data")
            .and_then(|d| d.get("TRX_GBP"))
            .and_then(serde_json::Value::as_f64)
    {
        cache_rate("trx_gbp", rate);
        return Ok(FxQuote {
            rate,
            is_fallback: false,
        });
    }

    // Source 2: CoinGecko
    let url = "https://api.coingecko.com/api/v3/simple/price?ids=tron&vs_currencies=gbp";
    match HTTP_CLIENT.get(url).send().await {
        Ok(resp) => {
            if let Ok(body) = resp.json::<serde_json::Value>().await
                && let Some(rate) = body
                    .get("tron")
                    .and_then(|v| v.get("gbp"))
                    .and_then(serde_json::Value::as_f64)
            {
                cache_rate("trx_gbp", rate);
                return Ok(FxQuote {
                    rate,
                    is_fallback: false,
                });
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "CoinGecko TRX/GBP failed, deriving from Binance TRXBTC * BTCGBP");
        }
    }

    // Source 2: Derive from TRXBTC * BTCGBP on Binance
    let trxbtc = fetch_binance_price("TRXBTC").await;
    let btcgbp = fetch_binance_price("BTCGBP").await;
    if let (Some(trx_btc), Some(btc_gbp)) = (trxbtc, btcgbp) {
        let rate = trx_btc * btc_gbp;
        cache_rate("trx_gbp", rate);
        return Ok(FxQuote {
            rate,
            is_fallback: false,
        });
    }

    tracing::warn!(fallback = FALLBACK_TRX_GBP, "All TRX/GBP sources failed");
    // Flagged, unlike the pre-cycle-7 tail which cached the fallback as
    // if it were live (the flag layer missed this fetcher entirely).
    cache_rate_flagged("trx_gbp", FALLBACK_TRX_GBP, true);
    Ok(FxQuote {
        rate: FALLBACK_TRX_GBP,
        is_fallback: true,
    })
}

/// Fetch GBP/USD exchange rate (used for stablecoin pricing).
/// Derives from CoinGecko BTC/GBP and BTC/USD (same-source ratio = accurate).
pub async fn fetch_gbp_usd_rate() -> Result<FxQuote, anyhow::Error> {
    if let Some(cached) = RATES_CACHE.get("gbp_usd_direct")
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return Ok(FxQuote {
            rate: cached.rate,
            is_fallback: cached.is_fallback,
        });
    }

    // CoinGecko: derive from BTC in both currencies (same source = accurate ratio)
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
                    return Ok(FxQuote {
                        rate,
                        is_fallback: false,
                    });
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "CoinGecko GBP/USD fetch failed, using fallback");
        }
    }

    cache_rate_flagged("gbp_usd_direct", FALLBACK_GBP_USD, true);
    Ok(FxQuote {
        rate: FALLBACK_GBP_USD,
        is_fallback: true,
    })
}

/// Helper: fetch a single price from Binance public ticker.
async fn fetch_binance_price(symbol: &str) -> Option<f64> {
    let url = format!("https://api.binance.com/api/v3/ticker/price?symbol={symbol}");
    match HTTP_CLIENT.get(&url).send().await {
        Ok(resp) => resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|body| body.get("price").and_then(serde_json::Value::as_f64)),
        Err(_) => None,
    }
}

/// Get all exchange rates (cached or fresh).
pub async fn get_all_rates() -> serde_json::Value {
    // Check local cache first
    if let Some(cached) = ALL_RATES_CACHE.get("all")
        && Utc::now() - cached.fetched_at < chrono::Duration::seconds(CACHE_TTL_SECS)
    {
        return cached.rate_json.clone();
    }

    // Source 1: CF Worker proxy (works from any network including Render)
    match fetch_rate_from_worker().await {
        Ok(worker_data) => {
            if let Some(data) = worker_data.get("data") {
                tracing::info!("Exchange rates fetched from CF Worker");
                ALL_RATES_CACHE.insert(
                    "all".to_string(),
                    CachedAllRates {
                        rate_json: data.clone(),
                        fetched_at: Utc::now(),
                    },
                );
                return data.clone();
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "CF Worker unreachable, falling back to direct APIs");
        }
    }

    // Source 2: Direct APIs (fallback if CF Worker is down). Display
    // aggregate — the bare rate is fine here; money paths go through
    // `live_rate` and refuse fallback quotes.
    let btc = fetch_btc_gbp_rate()
        .await
        .map_or(FALLBACK_BTC_GBP, |quote| quote.rate);
    let eth = fetch_eth_gbp_rate()
        .await
        .map_or(FALLBACK_ETH_GBP, |quote| quote.rate);
    let sol = fetch_sol_gbp_rate()
        .await
        .map_or(FALLBACK_SOL_GBP, |quote| quote.rate);
    let bnb = fetch_bnb_gbp_rate()
        .await
        .map_or(FALLBACK_BNB_GBP, |quote| quote.rate);
    let trx = fetch_trx_gbp_rate()
        .await
        .map_or(FALLBACK_TRX_GBP, |quote| quote.rate);
    let gbp_usd = fetch_gbp_usd_rate()
        .await
        .map_or(FALLBACK_GBP_USD, |quote| quote.rate);
    let stable_gbp = if gbp_usd > 0.0 {
        1.0 / gbp_usd
    } else {
        1.0 / FALLBACK_GBP_USD
    };

    let result = serde_json::json!({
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
    });

    ALL_RATES_CACHE.insert(
        "all".to_string(),
        CachedAllRates {
            rate_json: result.clone(),
            fetched_at: Utc::now(),
        },
    );

    result
}

/// Legacy constant for backward compatibility (used in payments.rs).
/// Prefer `fetch_gbp_usd_rate()` for live rates.
pub async fn gbp_to_usd_rate() -> f64 {
    fetch_gbp_usd_rate()
        .await
        .map_or(FALLBACK_GBP_USD, |quote| quote.rate)
}

/// Compatibility alias for `fetch_gbp_usd_rate()` — returns the bare
/// rate and SILENTLY falls back, so it must never price money (the
/// stablecoin path uses `fetch_gbp_usd_rate` + fail-closed `live_rate`).
pub async fn gbp_to_usd() -> f64 {
    gbp_to_usd_rate().await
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
        let rate = fetch_gbp_usd_rate()
            .await
            .map_or(FALLBACK_GBP_USD, |quote| quote.rate);
        assert!(rate > 1.0, "GBP/USD should be > 1.0");
        assert!(rate < 2.0, "GBP/USD should be < 2.0");
    }

    #[test]
    fn checked_refuses_fallback_quotes() {
        let live = FxQuote {
            rate: 1820.0,
            is_fallback: false,
        };
        let fallback = FxQuote {
            rate: 1460.0,
            is_fallback: true,
        };
        assert_eq!(live.checked(), Some(1820.0));
        assert_eq!(fallback.checked(), None);
    }

    #[tokio::test]
    async fn cache_hit_carries_the_fallback_flag() {
        // The structural property the TTL race violated: the quote a
        // cache hit returns knows it is the fallback, with no separate
        // flag lookup that can miss. Seed the cache flagged and fresh,
        // then fetch — the cache hit short-circuits before any network.
        cache_rate_flagged("btc_gbp", 1460.0, true);
        let quote = fetch_btc_gbp_rate().await.expect("cache hit");
        assert!(quote.is_fallback, "flagged cache entry must stay flagged");
        assert!((quote.rate - 1460.0).abs() < f64::EPSILON);

        cache_rate_flagged("btc_gbp", 1820.0, false);
        let quote = fetch_btc_gbp_rate().await.expect("cache hit");
        assert!(!quote.is_fallback, "live cache entry must stay live");
        assert!((quote.rate - 1820.0).abs() < f64::EPSILON);
    }
}
