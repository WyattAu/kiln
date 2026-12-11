use std::convert::Infallible;
use std::time::Duration;

use async_stream::stream;
use axum::Json;
use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use ecom_core::enums::CryptoCoin;
use ecom_core::{ApiResponse, CoreError};
use futures::stream::Stream;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};
use tokio::time::interval;
use uuid::Uuid;

use crate::exchange_rates;
use crate::state::AppState;

/// Payment expiry window in minutes.
const PAYMENT_EXPIRY_MINUTES: i64 = 60;

/// Convert an upstream `f64` rate into a strictly positive `Decimal`.
///
/// Fails closed: the historical fallback treated an unparseable rate as
/// `1` (1:1 with GBP), which would massively undercharge crypto payments.
fn rate_to_decimal(rate: Result<f64, anyhow::Error>, label: &str) -> Result<Decimal, CoreError> {
    let raw = rate
        .map_err(|error| {
            tracing::error!(%error, pair = label, "exchange rate fetch failed");
            error
        })
        .map_err(CoreError::Internal)?;
    Decimal::from_f64_retain(raw)
        .filter(|d| *d > Decimal::ZERO)
        .ok_or_else(|| {
            let error = anyhow::anyhow!(
                "exchange rate unusable (non-finite or non-positive) for {label}: {raw}"
            );
            tracing::error!(pair = label, rate = raw, "{}", error);
            CoreError::Internal(error)
        })
}

/// Fail-closed FX for money paths: a quote that came from the hardcoded
/// fallback refuses to price a payment (the double-digit-percent misprice
/// guard). The flag travels with the quote itself (`FxQuote`), so there
/// is no window between fetching and checking — the old
/// `is_fallback_rate` global lookup could miss after its cache TTL
/// expired and price a payment at the fallback (cycle 7 iteration 5).
fn live_rate(
    quote: Result<exchange_rates::FxQuote, anyhow::Error>,
    label: &str,
) -> Result<Decimal, CoreError> {
    let quote = quote.map_err(|error| {
        tracing::error!(%error, pair = label, "exchange rate fetch failed");
        CoreError::Internal(error)
    })?;
    let rate = quote.checked().ok_or_else(|| {
        tracing::warn!(
            pair = label,
            "Rejecting crypto payment creation — only fallback rate available"
        );
        CoreError::BadRequest(
            "Live exchange rates are temporarily unavailable. Please try again in a few minutes."
                .into(),
        )
    })?;
    rate_to_decimal(Ok(rate), label)
}

/// Divide a GBP total by a coin rate, quantized to `dp` decimal places.
fn convert(total: Decimal, rate: Decimal, dp: u32) -> Decimal {
    (total / rate).round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero)
}

#[allow(clippy::too_many_lines)]
#[utoipa::path(
    get,
    path = "/api/v1/payments/coins",
    tag = "payments",
    responses(
        (status = 200, description = "Supported crypto coins with networks and confirmation requirements",
         body = ecom_core::ApiResponse<Vec<CoinInfo>>)
    )
)]
pub async fn list_coins() -> Json<ApiResponse<Vec<CoinInfo>>> {
    Json(ApiResponse::ok(vec![
        CoinInfo {
            id: "eth".into(),
            label: "Ethereum".into(),
            symbol: "ETH".into(),
            confirmations: 1,
            networks: vec![
                "ethereum".into(),
                "base".into(),
                "arbitrum".into(),
                "xlayer".into(),
            ],
            network_names: vec![
                "Ethereum".into(),
                "Base".into(),
                "Arbitrum".into(),
                "XLayer".into(),
            ],
            gas_cost_gbp: "~0.01-2.50",
        },
        CoinInfo {
            id: "erc20".into(),
            label: "Any ERC-20 Token".into(),
            symbol: "ERC-20".into(),
            confirmations: 1,
            networks: vec![
                "ethereum".into(),
                "base".into(),
                "arbitrum".into(),
                "xlayer".into(),
            ],
            network_names: vec![
                "Ethereum".into(),
                "Base".into(),
                "Arbitrum".into(),
                "XLayer".into(),
            ],
            gas_cost_gbp: "~0.01-2.50",
        },
    ]))
}

pub async fn get_rates() -> Json<ApiResponse<serde_json::Value>> {
    let rates = exchange_rates::get_all_rates().await;
    Json(ApiResponse::ok(rates))
}

#[allow(clippy::too_many_lines)]
pub async fn create_payment(
    State(state): State<AppState>,
    Json(body): Json<CreatePaymentRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.payment_repo();
    let order = repo
        .find_pending_order_by_token(body.order_token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found or already paid".into()))?;

    let (order_id, _, total) = order;
    let coin: CryptoCoin = body
        .coin
        .parse()
        .map_err(|e: String| CoreError::BadRequest(e))?;

    // SECURITY: reject coins we cannot price correctly or verify on-chain.
    // - Generic Erc20/Bep20/Spl/Trc20: no per-contract price feed and no
    //   per-token decimals — the historic `_ =>` fallback silently stored
    //   the GBP total AS token units (incident 2026-08, ~20% underpayment).
    // - Bnb/Trx/Trc20: no receiving derivation configured.
    // - Sol/Spl: verification checker not operational in this deployment.
    // - Lusdt: no poller dispatch arm.
    match coin {
        CryptoCoin::Eth
        | CryptoCoin::Usdt
        | CryptoCoin::Usdc
        | CryptoCoin::Dai
        | CryptoCoin::Btc
        | CryptoCoin::Lbtc => {}
        other => {
            return Err(CoreError::BadRequest(format!(
                "{other} payments are not currently supported. Supported: ETH, USDT, USDC, DAI, BTC, L-BTC."
            )));
        }
    }

    // Derive a real HD wallet address. Fail hard if wallet is not configured
    // or derivation fails — never return a fake address to a customer.
    let wallet = state.wallet().ok_or_else(|| {
        tracing::error!("HD wallet not configured — cannot create crypto payment");
        CoreError::Internal(anyhow::anyhow!(
            "Cryptocurrency payments are not available. Please use Pay by Bank or Direct Debit."
        ))
    })?;

    let index = derive_address_index(&order_id);
    let derived = wallet.derive_address(&coin.to_string(), index).map_err(|e| {
        tracing::error!(
            order_id = %order_id,
            coin = %coin,
            error = %e,
            "HD wallet derivation failed"
        );
        CoreError::Internal(anyhow::anyhow!(
            "Failed to generate payment address. Please try again or use a different payment method."
        ))
    })?;

    tracing::info!(
        order_id = %order_id,
        coin = %coin,
        index,
        address = %derived.address,
        "Derived HD wallet address"
    );
    let payment_address = derived.address;

    let expires_at = chrono::Utc::now() + chrono::Duration::minutes(PAYMENT_EXPIRY_MINUTES);

    // Fetch current exchange rate and convert GBP total to crypto amount.
    // Dispatch rate fetching by coin family for correct conversion.
    // All math stays in `Decimal` end-to-end: the historical `f64`
    // round-trip violated the workspace money rule and its
    // `unwrap_or(0.0)` fallback silently divided by zero-priced totals.
    let (crypto_amount, exchange_rate) = match coin {
        // EVM native tokens
        CryptoCoin::Eth => {
            let rate = live_rate(exchange_rates::fetch_eth_gbp_rate().await, "ETH")?;
            let amount = convert(total, rate, 8);
            (amount, rate)
        }
        CryptoCoin::Bnb => {
            let rate = live_rate(exchange_rates::fetch_bnb_gbp_rate().await, "BNB")?;
            let amount = convert(total, rate, 8);
            (amount, rate)
        }
        // Stablecoins: 1:1 with USD
        CryptoCoin::Usdt | CryptoCoin::Usdc | CryptoCoin::Dai | CryptoCoin::Lusdt => {
            let gbp_usd = live_rate(exchange_rates::fetch_gbp_usd_rate().await, "GBP/USD")?;
            let amount =
                (total * gbp_usd).round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
            (amount, Decimal::from(1))
        }
        // Bitcoin family
        CryptoCoin::Btc | CryptoCoin::Lbtc => {
            let rate = live_rate(exchange_rates::fetch_btc_gbp_rate().await, "BTC")?;
            let amount = convert(total, rate, 8);
            (amount, rate)
        }
        // Solana family
        CryptoCoin::Sol | CryptoCoin::Spl => {
            let rate = live_rate(exchange_rates::fetch_sol_gbp_rate().await, "SOL")?;
            let amount = convert(total, rate, 8);
            (amount, rate)
        }
        // Tron family
        CryptoCoin::Trx | CryptoCoin::Trc20 => {
            let rate = live_rate(exchange_rates::fetch_trx_gbp_rate().await, "TRX")?;
            let amount = convert(total, rate, 8);
            (amount, rate)
        }
        // NOTE: there is deliberately NO catch-all arm. The explicit match
        // guard above rejects unsupported coins; if a new coin variant is
        // added to CryptoCoin without a pricing arm, compilation fails here
        // instead of silently mispricing. Rejected variants reach this arm
        // only if the guard above is ever removed — keep the rejection.
        other => {
            return Err(CoreError::BadRequest(format!(
                "{other} payments are not currently supported."
            )));
        }
    };

    // Fail closed when every live rate source failed and the quote came
    // from the hardcoded fallback: a stale fallback can misprice the
    // payment by double-digit percent (observed: ETH £1460 fallback vs
    // ~£1820 live). Refusing creation is recoverable for the customer
    // (retry in minutes); mispricing is not.
    // wallet_address is the merchant's master wallet identifier; payment_address
    // is the unique HD-derived address for this specific payment.
    let wallet_addr = state
        .wallet()
        .and_then(|w| w.wallet_info("").ok())
        .map_or_else(|| format!("pending_{coin}"), |info| info.master_xpub);

    let payment_id: Uuid = repo
        .insert_payment(
            order_id,
            &coin.to_string(),
            crypto_amount,
            &wallet_addr,
            &payment_address,
            coin.required_confirmations(),
            expires_at,
            exchange_rate,
            &body.network,
        )
        .await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "payment_id": payment_id.to_string(),
        "coin": coin.to_string(),
        "amount": crypto_amount,
        "address": payment_address,
        "network": body.network,
        "expires_at": expires_at.to_rfc3339(),
        "required_confirmations": coin.required_confirmations(),
    }))))
}

pub async fn get_payment(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let row = state
        .payment_repo()
        .find_basic_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Payment not found".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": row.id.to_string(),
        "order_id": row.order_id.to_string(),
        "coin": row.coin,
        "amount": row.amount,
        "address": row.payment_address,
        "status": row.status,
        "confirmations": row.confirmations,
        "required_confirmations": row.required_confirmations,
        "expires_at": row.expires_at.to_string(),
        "tx_hash": row.tx_hash,
        "network": row.network,
    }))))
}

pub async fn payment_stream(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let repo = state.payment_repo().clone();
    // Push-primary: wake the instant the bridge reports a status flip
    // for THIS payment; the 30 s poll is the backstop for missed
    // notifies, reconnect windows, and pre-trigger rows. Steady-state
    // DB cost drops from 0.2 QPS per watcher to ~1 query per change.
    let mut notify_rx = crate::realtime_bridge::subscribe();

    let stream = stream! {
        let mut backstop = interval(Duration::from_secs(30));
        let mut last_status = String::new();

        loop {
            tokio::select! {
                _ = backstop.tick() => {},
                msg = notify_rx.recv() => {
                    match msg {
                        Ok(crate::realtime_bridge::BridgeEvent::Payment { payment_id, .. })
                            if payment_id == id => {},
                        // Other payments' flips are irrelevant here.
                        Ok(_) => continue,
                        // Lagged (burst evicted our slot) or sender gone:
                        // fall through to the backstop query below.
                        Err(_) => {},
                    }
                }
            }

            let result = repo.find_stream_by_id(id).await;

            match result {
                Ok(Some(row)) => {
                    let status = row.status.clone();
                    if status != last_status {
                        last_status = status.clone();
                        let data = serde_json::json!({
                            "id": row.id.to_string(),
                            "order_id": row.order_id.to_string(),
                            "coin": row.coin,
                            "amount": row.amount,
                            "address": row.payment_address,
                            "status": row.status,
                            "confirmations": row.confirmations,
                            "required_confirmations": row.required_confirmations,
                            "expires_at": row.expires_at.to_rfc3339(),
                            "tx_hash": row.tx_hash,
                        });
                        yield Ok(Event::default().event("status").data(data.to_string()));
                    }

                    if matches!(
                        status.as_str(),
                        "completed" | "expired" | "failed" | "refunded" | "paid"
                    ) {
                        break;
                    }
                }
                Ok(None) => {
                    yield Ok(Event::default().event("error").data("Payment not found"));
                    break;
                }
                Err(e) => {
                    tracing::error!(error = %e, payment_id = %id, "payment_stream: DB query failed");
                    yield Ok(Event::default().event("error").data("Database error"));
                    break;
                }
            }
        }
    };

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(30))
            .text("ping"),
    )
}

#[derive(Debug, Deserialize)]
pub struct CreatePaymentRequest {
    pub order_token: Uuid,
    pub coin: String,
    /// Blockchain network (mainnet, bsc, polygon, arbitrum, tron).
    /// Defaults to "mainnet" if not specified.
    #[serde(default = "default_network")]
    pub network: String,
}

fn default_network() -> String {
    "mainnet".to_string()
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CoinInfo {
    pub id: String,
    pub label: String,
    pub symbol: String,
    pub confirmations: i32,
    pub networks: Vec<String>,
    pub network_names: Vec<String>,
    pub gas_cost_gbp: &'static str,
}

/// Derive a deterministic u32 index from a UUID for HD wallet address generation.
/// Uses a simple hash of the UUID bytes.
const fn derive_address_index(id: &Uuid) -> u32 {
    let bytes = id.as_bytes();
    let raw = u32::from_be_bytes([
        bytes[0] ^ bytes[4] ^ bytes[8] ^ bytes[12],
        bytes[1] ^ bytes[5] ^ bytes[9] ^ bytes[13],
        bytes[2] ^ bytes[6] ^ bytes[10] ^ bytes[14],
        bytes[3] ^ bytes[7] ^ bytes[11] ^ bytes[15],
    ]);
    // Mask to BIP32 non-hardened range (0 to 2^31-1).
    // Without this, values >= 2^31 cause DerivationPath::from_str to fail.
    raw & 0x7FFF_FFFF
}
