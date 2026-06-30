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
const PAYMENT_EXPIRY_MINUTES: i64 = 15;

#[allow(clippy::too_many_lines)]
pub async fn list_coins() -> Json<ApiResponse<Vec<CoinInfo>>> {
    Json(ApiResponse::ok(vec![
        CoinInfo {
            id: "btc".into(),
            label: "Bitcoin".into(),
            symbol: "BTC".into(),
            confirmations: 3,
            networks: vec!["bitcoin".into()],
            network_names: vec!["Bitcoin".into()],
            gas_cost_gbp: "~0.05",
        },
        CoinInfo {
            id: "eth".into(),
            label: "Ethereum".into(),
            symbol: "ETH".into(),
            confirmations: 12,
            networks: vec![
                "ethereum".into(),
                "bsc".into(),
                "polygon".into(),
                "arbitrum".into(),
                "base".into(),
                "linea".into(),
            ],
            network_names: vec![
                "Ethereum".into(),
                "BSC".into(),
                "Polygon".into(),
                "Arbitrum".into(),
                "Base".into(),
                "Linea".into(),
            ],
            gas_cost_gbp: "~0.01-15",
        },
        CoinInfo {
            id: "usdt".into(),
            label: "Tether".into(),
            symbol: "USDT".into(),
            confirmations: 12,
            networks: vec![
                "ethereum".into(),
                "bsc".into(),
                "polygon".into(),
                "arbitrum".into(),
                "base".into(),
                "linea".into(),
                "tron".into(),
            ],
            network_names: vec![
                "Ethereum".into(),
                "BSC".into(),
                "Polygon".into(),
                "Arbitrum".into(),
                "Base".into(),
                "Linea".into(),
                "Tron".into(),
            ],
            gas_cost_gbp: "~0.001-15",
        },
        CoinInfo {
            id: "usdc".into(),
            label: "USD Coin".into(),
            symbol: "USDC".into(),
            confirmations: 12,
            networks: vec![
                "ethereum".into(),
                "bsc".into(),
                "polygon".into(),
                "arbitrum".into(),
                "base".into(),
                "linea".into(),
            ],
            network_names: vec![
                "Ethereum".into(),
                "BSC".into(),
                "Polygon".into(),
                "Arbitrum".into(),
                "Base".into(),
                "Linea".into(),
            ],
            gas_cost_gbp: "~0.001-15",
        },
        CoinInfo {
            id: "sol".into(),
            label: "Solana".into(),
            symbol: "SOL".into(),
            confirmations: 32,
            networks: vec!["solana".into()],
            network_names: vec!["Solana Mainnet".into()],
            gas_cost_gbp: "~0.0005",
        },
        CoinInfo {
            id: "sol_usdt".into(),
            label: "Tether (Solana)".into(),
            symbol: "USDT".into(),
            confirmations: 32,
            networks: vec!["solana".into()],
            network_names: vec!["Solana Mainnet".into()],
            gas_cost_gbp: "~0.0005",
        },
        CoinInfo {
            id: "sol_usdc".into(),
            label: "USD Coin (Solana)".into(),
            symbol: "USDC".into(),
            confirmations: 32,
            networks: vec!["solana".into()],
            network_names: vec!["Solana Mainnet".into()],
            gas_cost_gbp: "~0.0005",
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

    // Derive a real HD wallet address if wallet is configured,
    // otherwise fall back to a placeholder.
    let payment_address = state.wallet().map_or_else(
        || {
            tracing::warn!("HD wallet not configured, using placeholder address");
            format!("fake_{coin}_address_{}", Uuid::new_v4())
        },
        |wallet| {
            // Use order_id as a deterministic index (hash to u32)
            let index = derive_address_index(&order_id);
            match wallet.derive_address(&coin.to_string(), index) {
                Ok(derived) => {
                    tracing::info!(
                        order_id = %order_id,
                        coin = %coin,
                        index,
                        address = %derived.address,
                        "Derived HD wallet address"
                    );
                    derived.address
                }
                Err(e) => {
                    tracing::warn!(
                        order_id = %order_id,
                        coin = %coin,
                        error = %e,
                        "HD wallet derivation failed, using placeholder address"
                    );
                    // Include error in placeholder for debugging
                    format!(
                        "fake_{coin}_address_{}_err_{}",
                        Uuid::new_v4(),
                        e.to_string().replace(' ', "_")
                    )
                }
            }
        },
    );

    let expires_at = chrono::Utc::now() + chrono::Duration::minutes(PAYMENT_EXPIRY_MINUTES);

    // Fetch current exchange rate and convert GBP total to crypto amount.
    // For BTC/LBTC, we use the BTC/GBP rate; for ETH, the ETH/GBP rate;
    // for stablecoins (USDT, USDC, LUSDT), we convert GBP to USD equivalent.
    let (crypto_amount, exchange_rate) = match coin {
        CryptoCoin::Btc | CryptoCoin::Lbtc => {
            let rate = exchange_rates::fetch_btc_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        CryptoCoin::Eth => {
            let rate = exchange_rates::fetch_eth_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        CryptoCoin::Sol => {
            let rate = exchange_rates::fetch_sol_gbp_rate().await?;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) / rate;
            (
                Decimal::from_str(&format!("{amount:.8}")).unwrap_or(total),
                Decimal::from_str(&rate.to_string()).unwrap_or_else(|_| Decimal::from(1)),
            )
        }
        _ => {
            // Stablecoins (USDT, USDC, LUSDT, SOL_USDT, SOL_USDC): 1:1 with USD
            let gbp_usd = gbp_to_usd().await;
            let amount = total.to_string().parse::<f64>().unwrap_or(0.0) * gbp_usd;
            (
                Decimal::from_str(&format!("{amount:.2}")).unwrap_or(total),
                Decimal::from(1),
            )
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
                        "completed" | "expired" | "failed" | "refunded"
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
