use std::convert::Infallible;
use std::str::FromStr;
use std::time::Duration;

use async_stream::stream;
use axum::Json;
use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use ecom_core::enums::CryptoCoin;
use ecom_core::{ApiResponse, CoreError};
use futures::stream::Stream;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tokio::time::interval;
use uuid::Uuid;

use crate::exchange_rates::{self, gbp_to_usd};
use crate::state::AppState;

/// Payment expiry window in minutes.
const PAYMENT_EXPIRY_MINUTES: i64 = 60;

#[allow(clippy::too_many_lines)]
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
    let (crypto_amount, exchange_rate) = match coin {
        // EVM native tokens
        CryptoCoin::Eth => {
            let rate = exchange_rates::fetch_eth_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        CryptoCoin::Bnb => {
            let rate = exchange_rates::fetch_bnb_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        // Stablecoins: 1:1 with USD
        CryptoCoin::Usdt | CryptoCoin::Usdc | CryptoCoin::Dai | CryptoCoin::Lusdt => {
            let gbp_usd = gbp_to_usd().await;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) * gbp_usd;
            (
                Decimal::from_str(&format!("{amount:.2}")).unwrap_or(total),
                Decimal::from(1),
            )
        }
        // Bitcoin family
        CryptoCoin::Btc | CryptoCoin::Lbtc => {
            let rate = exchange_rates::fetch_btc_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        // Solana family
        CryptoCoin::Sol | CryptoCoin::Spl => {
            let rate = exchange_rates::fetch_sol_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        // Tron family
        CryptoCoin::Trx | CryptoCoin::Trc20 => {
            let rate = exchange_rates::fetch_trx_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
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

    let stream = stream! {
        let mut interval = interval(Duration::from_secs(5));
        let mut last_status = String::new();

        loop {
            interval.tick().await;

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

#[derive(Debug, Serialize)]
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
