#![allow(
    clippy::doc_markdown,
    clippy::missing_docs_in_private_items,
    missing_docs
)]

//! Payment polling worker.
//!
//! Periodically checks pending payments against blockchain APIs
//! and updates their confirmation status.

use anyhow::{Context, Result};
use ecom_core::enums::PaymentStatus;
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_db::repositories::payment_repo::{PaymentRepo, PendingPayment};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::time;
use uuid::Uuid;

use crate::notifications::NotificationService;
use crate::stock_release::release_order_reservations;
use crate::worker_lock::WorkerLock;

/// ERC-20 / TRC-20 token contract addresses per network.
///
/// Stablecoins have different contract addresses on each EVM chain.
/// Returns the correct contract for the given coin + network pair.
mod token_contracts {
    /// Get the token contract address for a given coin and network.
    /// Returns the Ethereum mainnet address as fallback.
    pub fn get_contract(coin: &str, network: &str) -> Option<&'static str> {
        match (coin, network) {
            // USDT (native)
            ("usdt", "ethereum" | "mainnet" | "") => Some(ETH_USDT),
            ("usdt", "base") => Some(BASE_USDT),
            ("usdt", "arbitrum") => Some(ARBITRUM_USDT),
            ("usdt", "xlayer") => Some(XLAYER_USDT),
            // USDC
            ("usdc", "ethereum" | "mainnet" | "") => Some(ETH_USDC),
            ("usdc", "base") => Some(BASE_USDC),
            ("usdc", "arbitrum") => Some(ARBITRUM_USDC),
            // DAI
            ("dai", "ethereum" | "mainnet" | "") => Some(ETH_DAI),
            ("dai", "base") => Some(BASE_DAI),
            ("dai", "arbitrum") => Some(ARBITRUM_DAI),
            _ => None,
        }
    }

    /// Get ALL known token contracts for a network (for generic ERC-20 verification).
    /// Returns a list of contract addresses to check for incoming transfers.
    pub fn get_all_contracts(network: &str) -> Vec<&'static str> {
        let mut contracts = Vec::new();
        // Check all known stablecoins for this network
        for coin in &["usdt", "usdc", "dai"] {
            if let Some(addr) = get_contract(coin, network) {
                contracts.push(addr);
            }
        }
        // XLayer: also check USDT0 (bridged from Ethereum)
        if network == "xlayer" {
            contracts.push(XLAYER_USDT0);
        }
        contracts
    }

    // USDT contracts per network
    pub const ETH_USDT: &str = "0xdAC17F958D2ee523a2206206994597C13D831ec7";
    pub const BASE_USDT: &str = "0xfde4C96c8593536E31F229A893bFBd1F5dBA0953";
    pub const ARBITRUM_USDT: &str = "0xFd086bC7CD5C481DCC9C85ebE478A1C0b69FCbb9";
    pub const XLAYER_USDT: &str = "0xe8a831be494c57586057b6dba130615121568e6e";

    // USDT0 (bridged from Ethereum via OKX Bridge)
    pub const XLAYER_USDT0: &str = "0x779Ded0c9e1022225f8E0630b35a9b54bE713736";

    // USDC contracts per network
    pub const ETH_USDC: &str = "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48";
    pub const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
    pub const ARBITRUM_USDC: &str = "0xaf88d065e77c8cC2239327C5EDb3A432268e5831";

    // DAI contracts per network
    pub const ETH_DAI: &str = "0x6B175474E89094C44Da98b954EedeAC495271d0F";
    pub const BASE_DAI: &str = "0x50c5725949A6F0c72E6C4a641F24049A917DB0Cb";
    pub const ARBITRUM_DAI: &str = "0xDA10009cBd5D07dd0CeCc66161FC93D7c9000da1";
}

/// Default Solana RPC endpoint (public, rate-limited to ~10 req/s shared).
const DEFAULT_SOLANA_RPC_URL: &str = "https://api.mainnet-beta.solana.com";

/// Configuration for the payment poller.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollerConfig {
    /// Polling interval in seconds (default: 60).
    pub interval_secs: u64,
    /// Payment expiry in minutes (default: 15).
    pub expiry_minutes: i32,
    /// Mempool.space API base URL for Bitcoin (default).
    #[serde(default = "default_mempool_api_url")]
    pub mempool_api_url: String,
    /// Liquid block explorer API URL.
    #[serde(default = "default_liquid_api_url")]
    pub liquid_api_url: String,
    /// Etherscan API base URL (Ethereum).
    #[serde(default = "default_etherscan_api_url")]
    pub etherscan_api_url: String,
    /// Etherscan API key (optional; improves rate limits).
    #[serde(default)]
    pub etherscan_api_key: String,
    /// Tronscan/TronGrid API base URL.
    #[serde(default = "default_tronscan_api_url")]
    pub tronscan_api_url: String,
    /// Tronscan API key (optional).
    #[serde(default)]
    pub tronscan_api_key: String,
    /// BscScan API key (optional; shared Etherscan-compatible API).
    #[serde(default)]
    pub bscscan_api_key: String,
    /// PolygonScan API key (optional).
    #[serde(default)]
    pub polygonscan_api_key: String,
    /// Arbiscan API key (optional).
    #[serde(default)]
    pub arbiscan_api_key: String,
    /// Solana RPC endpoint URL.
    /// Defaults to the public endpoint; set to a paid provider (Helius/QuickNode)
    /// for production reliability and higher rate limits.
    #[serde(default = "default_solana_rpc_url")]
    pub solana_rpc_url: String,
}

fn default_mempool_api_url() -> String {
    "https://mempool.space/api".to_string()
}

fn default_liquid_api_url() -> String {
    "https://blockstream.info/liquid/api".to_string()
}

fn default_etherscan_api_url() -> String {
    "https://api.etherscan.io/api".to_string()
}

fn default_tronscan_api_url() -> String {
    "https://api.trongrid.io".to_string()
}

fn default_solana_rpc_url() -> String {
    DEFAULT_SOLANA_RPC_URL.to_string()
}

impl Default for PollerConfig {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            expiry_minutes: 15,
            mempool_api_url: default_mempool_api_url(),
            liquid_api_url: default_liquid_api_url(),
            etherscan_api_url: default_etherscan_api_url(),
            etherscan_api_key: String::new(),
            tronscan_api_url: default_tronscan_api_url(),
            tronscan_api_key: String::new(),
            bscscan_api_key: String::new(),
            polygonscan_api_key: String::new(),
            arbiscan_api_key: String::new(),
            solana_rpc_url: default_solana_rpc_url(),
        }
    }
}

/// Blockchain transaction info returned from an explorer API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxInfo {
    /// Transaction hash.
    pub tx_hash: String,
    /// Number of confirmations.
    pub confirmations: i32,
    /// Amount received (in smallest unit: satoshis for BTC, wei for ETH, token units for ERC-20).
    pub value: String,
}

/// Order summary tuple used when sending the crypto payment-received email.
///
/// Fields mirror the columns selected by
/// `OrderRepo::find_brief_by_payment_id`:
/// `(id, order_number, email, first_name, shipping_cost, total, locale,
/// secure_token, created_at, shipping_address)`.
type OrderBrief = (
    Uuid,
    String,
    String,
    String,
    Decimal,
    Decimal,
    String,
    String,
    chrono::DateTime<chrono::Utc>,
    Option<serde_json::Value>,
);

/// The payment polling worker.
#[derive(Clone)]
pub struct PaymentPoller {
    pool: PgPool,
    config: PollerConfig,
    http: reqwest::Client,
    notifications: Option<Arc<NotificationService>>,
    invoice_sender: Option<Arc<crate::InvoiceSender>>,
    worker_lock: Option<WorkerLock>,
    /// `(bot_token, chat_id)` — when set, confirmed crypto payments ping the
    /// ops Telegram chat (parity with `payment_pipeline::confirm_payment`).
    telegram_creds: Option<(String, String)>,
}

impl PaymentPoller {
    #[must_use]
    pub fn new(pool: PgPool, config: PollerConfig) -> Self {
        Self {
            pool,
            config,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .connect_timeout(std::time::Duration::from_secs(3))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            notifications: None,
            invoice_sender: None,
            worker_lock: None,
            telegram_creds: None,
        }
    }

    #[must_use]
    pub fn with_notifications(
        pool: PgPool,
        config: PollerConfig,
        notifications: Arc<NotificationService>,
    ) -> Self {
        Self {
            pool,
            config,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .connect_timeout(std::time::Duration::from_secs(3))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            notifications: Some(notifications),
            invoice_sender: None,
            worker_lock: None,
            telegram_creds: None,
        }
    }

    /// Attach the branded invoice sender so confirmed crypto payments trigger
    /// an invoice email.
    #[must_use]
    pub fn with_invoice_sender(mut self, invoice_sender: Arc<crate::InvoiceSender>) -> Self {
        self.invoice_sender = Some(invoice_sender);
        self
    }

    /// Attach Telegram credentials so confirmed crypto payments ping the ops
    /// chat, matching every other rail via `payment_pipeline::confirm_payment`.
    #[must_use]
    pub fn with_telegram(mut self, bot_token: String, chat_id: String) -> Self {
        self.telegram_creds = Some((bot_token, chat_id));
        self
    }

    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));
        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting payment poller"
        );
        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("payment_poller", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("payment_poller: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.poll_cycle().await {
                tracing::error!(error = %e, "Payment poll cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("payment_poller").await;
            }
        }
    }

    pub async fn poll_cycle(&self) -> Result<()> {
        let pending = self.get_pending_payments().await?;
        tracing::info!(count = pending.len(), "Polling pending payments");
        for payment in &pending {
            if let Err(e) = self.check_payment(payment).await {
                tracing::warn!(payment_id = %payment.id, error = %e, "Failed to check payment");
            }
        }
        self.expire_payments().await?;
        Ok(())
    }

    async fn get_pending_payments(&self) -> Result<Vec<PendingPayment>> {
        let payments = PaymentRepo::new(self.pool.clone())
            .find_pending_for_polling(50)
            .await
            .context("Failed to fetch pending payments")?;
        Ok(payments)
    }

    /// Check a single payment against the blockchain, including amount verification.
    #[allow(clippy::too_many_lines)]
    async fn check_payment(&self, payment: &PendingPayment) -> Result<()> {
        let tx_info = match payment.coin.as_str() {
            "eth" => {
                // Route to correct explorer based on network
                let explorer_url = match payment.network.as_str() {
                    "base" => "https://api.basescan.org/api",
                    "arbitrum" => "https://api.arbiscan.io/api",
                    "xlayer" => "https://www.oklink.com/api",
                    _ => &self.config.etherscan_api_url, // default: ethereum mainnet
                };
                self.check_eth_native_at(&payment.payment_address, explorer_url)
                    .await?
            }
            "erc20" => {
                // Generic ERC-20: check for any token transfer to the address.
                // Check ALL known contracts for this network (includes native + bridged tokens).
                let explorer_url = match payment.network.as_str() {
                    "base" => "https://api.basescan.org/api",
                    "arbitrum" => "https://api.arbiscan.io/api",
                    "xlayer" => "https://www.oklink.com/api",
                    _ => &self.config.etherscan_api_url,
                };

                let contracts = token_contracts::get_all_contracts(&payment.network);
                let mut found = None;
                for addr in &contracts {
                    if let Some(info) = self
                        .check_erc20_token_at(&payment.payment_address, addr, explorer_url)
                        .await?
                    {
                        found = Some(info);
                        break;
                    }
                }
                found
            }
            "usdt" | "usdc" | "dai" => {
                // Known stablecoin — check specific contract
                let explorer_url = match payment.network.as_str() {
                    "base" => "https://api.basescan.org/api",
                    "arbitrum" => "https://api.arbiscan.io/api",
                    "xlayer" => "https://www.oklink.com/api",
                    _ => &self.config.etherscan_api_url,
                };
                let contract = token_contracts::get_contract(&payment.coin, &payment.network);
                if let Some(addr) = contract {
                    self.check_erc20_token_at(&payment.payment_address, addr, explorer_url)
                        .await?
                } else {
                    None
                }
            }
            // ── Bitcoin (UTXO) ──────────────────────────────────
            "btc" => {
                self.check_utxo_address(&payment.payment_address, false)
                    .await?
            }
            "lbtc" => {
                self.check_utxo_address(&payment.payment_address, true)
                    .await?
            }
            // ── Solana ──────────────────────────────────────────
            "sol" => self.check_sol_native(&payment.payment_address).await?,
            "spl" => {
                // SPL token — check for any SPL transfer
                // The ATA address is the payment address for SPL tokens
                self.check_sol_spl(&payment.payment_address, "").await?
            }
            // ── Tron ────────────────────────────────────────────
            "trx" | "trc20" => self.check_tron_address(&payment.payment_address).await?,
            coin => {
                tracing::warn!(coin = %coin, "Unsupported coin for verification");
                None
            }
        };

        if let Some(info) = tx_info {
            // Amount verification: convert expected amount to smallest unit
            let expected_smallest = Self::amount_to_smallest_unit(&payment.coin, payment.amount);
            let tx_value: u128 = info.value.parse().unwrap_or(0);

            if tx_value < expected_smallest {
                // Calculate percentage received for admin alerting
                let pct = if expected_smallest > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    {
                        (tx_value as f64 / expected_smallest as f64) * 100.0
                    }
                } else {
                    0.0
                };
                tracing::warn!(
                    payment_id = %payment.id,
                    coin = %payment.coin,
                    expected = expected_smallest,
                    received = tx_value,
                    pct = format!("{pct:.1}%"),
                    "Underpayment detected — marking as underpaid for admin review"
                );
                // Mark the payment as failed so it's visible to admin,
                // instead of sitting in "confirming" forever.
                if let Err(e) = sqlx::query(
                    "UPDATE payments SET status = 'failed', updated_at = now() WHERE id = $1",
                )
                .bind(payment.id)
                .execute(&self.pool)
                .await
                {
                    tracing::error!(error = %e, payment_id = %payment.id, "Failed to mark underpayment as failed");
                }
                // Release stock reservation since payment is effectively failed.
                let order_id: Option<(Uuid,)> =
                    sqlx::query_as("SELECT order_id FROM payments WHERE id = $1")
                        .bind(payment.id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten();
                if let Some((oid,)) = order_id {
                    let _ = release_order_reservations(&self.pool, oid).await;
                }
                return Ok(());
            }

            let amount_ok = tx_value >= expected_smallest;
            self.update_confirmations(
                payment.id,
                info.confirmations,
                Some(&info.tx_hash),
                amount_ok,
            )
            .await?;
        }

        Ok(())
    }

    /// Convert a Decimal crypto amount to smallest unit (u128).
    fn amount_to_smallest_unit(coin: &str, amount: rust_decimal::Decimal) -> u128 {
        use rust_decimal::prelude::*;
        let multiplier = match coin {
            "btc" | "lbtc" | "lusdt" => Decimal::from(100_000_000), // satoshis
            "eth" => Decimal::from(10u64.pow(18)),                  // wei
            "sol" => Decimal::from(1_000_000_000),                  // lamports (9 decimals)
            _ => Decimal::from(1_000_000),                          // 6 decimals (USDT/USDC/SPL)
        };
        let smallest = amount * multiplier;
        smallest.to_u128().unwrap_or(0)
    }

    async fn update_confirmations(
        &self,
        payment_id: Uuid,
        confirmations: i32,
        tx_hash: Option<&str>,
        amount_verified: bool,
    ) -> Result<()> {
        let repo = PaymentRepo::new(self.pool.clone());
        let required = repo.get_required_confirmations(payment_id).await?;
        let new_status = if confirmations >= required && amount_verified {
            PaymentStatus::Completed
        } else {
            PaymentStatus::Confirming
        };

        repo.update_confirmation_status(
            payment_id,
            confirmations,
            tx_hash,
            &new_status.to_string(),
        )
        .await?;

        if new_status == PaymentStatus::Completed {
            self.mark_order_paid(payment_id).await?;
        }
        Ok(())
    }

    /// Send the payment-received email for a confirmed crypto payment.
    ///
    /// `payment` is `(id, coin, amount, confirmations)` from the payments repo.
    /// `order` is the 10-tuple returned by `OrderRepo::find_brief_by_payment_id`:
    /// `(id, order_number, email, first_name, shipping_cost, total, locale,
    /// secure_token, created_at, shipping_address)`.
    async fn send_crypto_payment_received(
        &self,
        notifications: &NotificationService,
        payment: &(Uuid, String, Decimal, i32),
        order: &OrderBrief,
    ) {
        let (pay_id, coin, amount, confirmations) = payment;
        let (
            order_id,
            order_number,
            email,
            first_name,
            shipping_cost,
            total,
            locale,
            order_token,
            created_at,
            shipping_address,
        ) = order;
        // The email shows the crypto amount received (`amount coin`) and the
        // GBP settlement total separately; `total` is the order's actual GBP
        // total, not the crypto amount.
        let gbp_total = total.to_string();
        let order_date_display = created_at.format("%d %b %Y").to_string();
        let shipping_address_display =
            ecom_email::templates::format_shipping_address(shipping_address.as_ref());
        let payment_method_key = ecom_email::templates::payment_method_key("crypto");
        if let Err(e) = notifications
            .send_payment_received(
                *pay_id,
                *order_id,
                email,
                first_name,
                order_number,
                &order_date_display,
                coin,
                &amount.to_string(), // crypto amount paid, shown as `amount coin`
                &gbp_total,          // subtotal (crypto path: same as total)
                "",                  // promo_code
                "0.00",              // promo_discount
                &gbp_total,          // subtotal_after_promo
                &gbp_total,          // gbp_total
                &shipping_cost.to_string(),
                "GBP", // currency
                *confirmations,
                order_token,
                vec![], // items (empty for crypto poller path)
                locale,
                shipping_address_display,
                &payment_method_key,
            )
            .await
        {
            tracing::error!(error = %e, payment_id = %pay_id, "Failed to send crypto payment-received email");
        }
    }

    /// Ping the ops Telegram chat for a confirmed crypto payment.
    ///
    /// Best-effort: a Telegram failure must never fail the confirmation flow
    /// (email/invoice already went out), so errors only warn.
    async fn send_telegram_order_paid(
        &self,
        bot_token: &str,
        chat_id: &str,
        payment: &(Uuid, String, Decimal, i32),
        order_number: &str,
        email: &str,
        total_gbp: &Decimal,
    ) {
        let (_pay_id, coin, amount, confirmations) = payment;
        let message = format!(
            "*🔔 Crypto Payment Confirmed!*\n\n\
             *Order:* `{order_number}`\n\
             *Customer:* {email}\n\
             *Paid:* {amount} {coin} ({confirmations} confirmations)\n\
             *Total:* £{total_gbp}"
        );
        let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");
        match self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": message,
                "parse_mode": "Markdown",
            }))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                tracing::info!(order_number = %order_number, "Telegram crypto payment ping sent");
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                tracing::warn!(status = %status, body = %body, order_number = %order_number, "Telegram API rejected crypto payment ping");
            }
            Err(e) => {
                tracing::warn!(error = %e, order_number = %order_number, "Failed to send Telegram crypto payment ping");
            }
        }
    }

    async fn mark_order_paid(&self, payment_id: Uuid) -> Result<()> {
        let payment_repo = PaymentRepo::new(self.pool.clone());
        let order_repo = OrderRepo::new(self.pool.clone());

        let payment_info = payment_repo
            .find_payment_notification_info(payment_id)
            .await?;

        let order_info = order_repo.find_brief_by_payment_id(payment_id).await?;

        let affected = order_repo
            .mark_paid_by_payment_id_if_pending(payment_id)
            .await?;

        if affected > 0 {
            tracing::info!(payment_id = %payment_id, "Order marked as paid");
            // Hoist the destructure once so both the `send_payment_received`
            // call and the invoice-spawn locale lookup share the same owned values.
            // Tuple shape from `find_brief_by_payment_id`:
            // (order_id, order_number, email, first_name, shipping_cost, total,
            // locale, secure_token, created_at, shipping_address).
            if let (
                Some(notifications),
                Some(payment),
                Some((
                    order_id_val,
                    order_number,
                    email,
                    first_name,
                    shipping_cost,
                    total,
                    locale,
                    order_token,
                    created_at,
                    shipping_address,
                )),
            ) = (
                &self.notifications,
                &payment_info,
                order_info
                    .as_ref()
                    .map(|(id, on, em, fn_, sc, tot, loc, tok, cat, sa)| {
                        (
                            *id,
                            on.clone(),
                            em.clone(),
                            fn_.clone(),
                            *sc,
                            *tot,
                            loc.clone(),
                            tok.clone(),
                            *cat,
                            sa.clone(),
                        )
                    }),
            ) {
                let order_tuple = (
                    order_id_val,
                    order_number,
                    email,
                    first_name,
                    shipping_cost,
                    total,
                    locale.clone(),
                    order_token,
                    created_at,
                    shipping_address,
                );
                self.send_crypto_payment_received(notifications, payment, &order_tuple)
                    .await;

                // Telegram owner ping — same once-only window as the email
                // (guarded by mark_paid_by_payment_id_if_pending above).
                // Tuple fields: .1 = order_number, .2 = email, .5 = GBP total.
                if let Some((bot_token, chat_id)) = &self.telegram_creds {
                    self.send_telegram_order_paid(
                        bot_token,
                        chat_id,
                        payment,
                        &order_tuple.1,
                        &order_tuple.2,
                        &order_tuple.5,
                    )
                    .await;
                }

                // Deliver the branded invoice if configured (idempotent).
                if let Some(invoice_sender) = &self.invoice_sender {
                    let order_id = order_id_val;
                    let pool = self.pool.clone();
                    let invoice_sender = Arc::clone(invoice_sender);
                    let locale_for_invoice = locale.clone();
                    tokio::spawn(async move {
                        if let Err(e) = send_invoice_async(
                            &invoice_sender,
                            order_id,
                            &locale_for_invoice,
                            &pool,
                        )
                        .await
                        {
                            tracing::warn!(
                                error = %e,
                                order_id = %order_id,
                                "Failed to send invoice after crypto payment confirmation"
                            );
                        }
                    });
                }
            }
        }
        Ok(())
    }

    async fn expire_payments(&self) -> Result<usize> {
        // Atomically claim expired payments and return their order IDs. A
        // concurrent poller receives a disjoint set, so stock release is not
        // attempted twice for the same payment.
        let expired_orders = PaymentRepo::new(self.pool.clone())
            .expire_pending_orders()
            .await?;
        let count = expired_orders.len();

        // Release stock for each expired payment's order.
        for order_id in &expired_orders {
            let _ = release_order_reservations(&self.pool, *order_id).await?;
            tracing::info!(order_id = %order_id, "Released stock for expired crypto payment");
        }

        if count > 0 {
            tracing::info!(count, "Expired payments");
        }
        Ok(count)
    }

    /// Check a UTXO-based address (Bitcoin or Liquid) via block explorer API.
    async fn check_utxo_address(&self, address: &str, is_liquid: bool) -> Result<Option<TxInfo>> {
        let api_base = if is_liquid {
            &self.config.liquid_api_url
        } else {
            &self.config.mempool_api_url
        };

        let url = format!("{api_base}/address/{address}");
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("Failed to call {api_base} API"))?;
        if !response.status().is_success() {
            anyhow::bail!("{api_base} returned {}", response.status());
        }

        let body: serde_json::Value = response.json().await?;
        let chain_stats = body.get("chain_stats").context("Missing chain_stats")?;
        let funded_txo_sum = chain_stats
            .get("funded_txo_sum")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);

        if funded_txo_sum <= 0 {
            return Ok(None);
        }

        // Get chain tip for confirmation count
        let tip_url = format!("{api_base}/v1/blocks/tip/height");
        let current_height: i64 = match self.http.get(&tip_url).send().await {
            Ok(r) if r.status().is_success() => r
                .text()
                .await
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0),
            _ => 0,
        };

        // Get latest transaction
        let txs_url = format!("{api_base}/address/{address}/txs");
        let txs_response = self.http.get(&txs_url).send().await?;
        if txs_response.status().is_success() {
            let txs: Vec<serde_json::Value> = txs_response.json().await?;
            if let Some(latest_tx) = txs.first() {
                let txid = latest_tx
                    .get("txid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let status = latest_tx.get("status").cloned().unwrap_or_default();
                let block_height = status
                    .get("block_height")
                    .and_then(serde_json::Value::as_i64);
                let confirmations = match block_height {
                    Some(h) if current_height > 0 => {
                        i32::try_from(current_height - h + 1).unwrap_or(i32::MAX)
                    }
                    Some(_) => 1,
                    None => 0,
                };
                return Ok(Some(TxInfo {
                    tx_hash: txid,
                    confirmations,
                    value: funded_txo_sum.to_string(),
                }));
            }
        }
        Ok(None)
    }

    /// Check native ETH at a specific explorer URL.
    async fn check_eth_native_at(
        &self,
        address: &str,
        explorer_url: &str,
    ) -> Result<Option<TxInfo>> {
        self.check_etherscan(address, "txlist", None, explorer_url)
            .await
    }

    /// Check ERC-20 token transfers via Etherscan tokentx endpoint.
    #[allow(dead_code)]
    async fn check_erc20_token(&self, address: &str, contract: &str) -> Result<Option<TxInfo>> {
        self.check_etherscan(
            address,
            "tokentx",
            Some(contract),
            &self.config.etherscan_api_url,
        )
        .await
    }

    /// Check Tron address for TRC-20 USDT/USDC transfers via TronGrid API.
    ///
    /// Uses the dedicated `/v1/accounts/{addr}/transactions/trc20` endpoint
    /// which returns structured token transfer data including the actual
    /// transfer amount (not gas/energy usage).
    async fn check_tron_address(&self, address: &str) -> Result<Option<TxInfo>> {
        // The TRC-20 endpoint provides clean amount data.
        let url = format!(
            "{}/v1/accounts/{address}/transactions/trc20?limit=5&order_by=block_timestamp,desc&only_to=true&contract_address={tron_usdt}",
            self.config.tronscan_api_url,
            // Filter by USDT contract on Tron: TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t
            tron_usdt = "TR7NHqjeKQxGTCi8q8ZY4pL8otSzgjLj6t",
        );

        let response = self
            .http
            .get(&url)
            .header("TRON-PRO-API-KEY", &self.config.tronscan_api_key)
            .send()
            .await
            .context("Failed to call TronGrid TRC-20 API")?;

        if !response.status().is_success() {
            tracing::warn!(status = %response.status(), "TronGrid TRC-20 API error");
            return Ok(None);
        }

        let body: serde_json::Value = response.json().await?;
        let txs = body.get("data").and_then(|v| v.as_array());

        if let Some(txs) = txs {
            for tx in txs {
                // Verify the transaction is a successful transfer TO our address.
                let to = tx.get("to").and_then(|v| v.as_str()).unwrap_or("");
                if to != address {
                    continue;
                }

                let txid = tx
                    .get("transaction_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                if txid.is_empty() {
                    continue;
                }

                // The transaction appearing in the TRC-20 endpoint confirms it
                // was successful. The `value` field is the actual token amount
                // in smallest unit (6 decimals for USDT/USDC).
                let value = tx
                    .get("value")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("0")
                    .to_string();

                if value != "0" {
                    // Tron confirmation model: check if the transaction is in a
                    // confirmed block. TronGrid returns block_timestamp; we
                    // consider transactions older than ~1 minute as confirmed.
                    let block_ts = tx
                        .get("block_timestamp")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0);
                    let now = chrono::Utc::now().timestamp_millis();
                    let confirmed = block_ts > 0 && (now - block_ts) > 60_000;

                    return Ok(Some(TxInfo {
                        tx_hash: txid,
                        confirmations: if confirmed { 19 } else { 1 },
                        value,
                    }));
                }
            }
        }

        Ok(None)
    }

    /// Check ERC-20 token at a specific explorer URL.
    async fn check_erc20_token_at(
        &self,
        address: &str,
        contract: &str,
        explorer_url: &str,
    ) -> Result<Option<TxInfo>> {
        self.check_etherscan(address, "tokentx", Some(contract), explorer_url)
            .await
    }

    /// Generic Etherscan query supporting both native and token transfers.
    async fn check_etherscan(
        &self,
        address: &str,
        action: &str,
        contract: Option<&str>,
        explorer_url: &str,
    ) -> Result<Option<TxInfo>> {
        use std::fmt::Write;
        let mut url = format!(
            "{explorer_url}?module=account&action={action}&address={address}&startblock=0&endblock=99999999&sort=desc&page=1&offset=5"
        );
        if let Some(c) = contract {
            let _ = write!(url, "&contractaddress={c}");
        }
        if !self.config.etherscan_api_key.is_empty() {
            let _ = write!(url, "&apikey={}", self.config.etherscan_api_key);
        }

        let response = self
            .http
            .get(&url)
            .send()
            .await
            .context("Failed to call Etherscan API")?;
        if !response.status().is_success() {
            anyhow::bail!("Etherscan returned {}", response.status());
        }

        let body: serde_json::Value = response.json().await?;

        if body.get("status").and_then(|v| v.as_str()) != Some("1") {
            // "0" with message "No transactions found" is the genuine
            // empty case; anything else (rate limit "Max rate limit
            // reached", missing key, proxy errors) means we could NOT
            // actually check — log loudly so throttling never silently
            // starves a payment to expiry.
            let msg = body
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            if msg != "No transactions found" {
                tracing::warn!(
                    explorer = %url,
                    message = %msg,
                    "Etherscan-family API refused the query — payment check inconclusive (possible rate limit)"
                );
            }
            return Ok(None);
        }

        let result = body.get("result").and_then(|v| v.as_array());
        let Some(txs) = result else { return Ok(None) };

        // Find the first incoming transaction (to == our address)
        for tx in txs {
            let to = tx
                .get("to")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            if to != address.to_lowercase() {
                continue; // Skip outgoing transactions
            }
            let txid = tx
                .get("hash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let value_str = tx.get("value").and_then(|v| v.as_str()).unwrap_or("0");
            let confirmations: i32 = tx
                .get("confirmations")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);

            return Ok(Some(TxInfo {
                tx_hash: txid,
                confirmations,
                value: value_str.to_string(),
            }));
        }

        Ok(None)
    }

    /// Check for native SOL transfers to an address via Solana JSON-RPC.
    ///
    /// Uses `getSignaturesForAddress` to find recent transactions, then
    /// `getTransaction` to extract transfer details and confirmations.
    async fn check_sol_native(&self, address: &str) -> Result<Option<TxInfo>> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;

        // Step 1: Get recent signatures for this address.
        let sigs_resp: serde_json::Value = client
            .post(&self.config.solana_rpc_url)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getSignaturesForAddress",
                "params": [address, {"limit": 5}]
            }))
            .send()
            .await?
            .json()
            .await?;

        let sigs = sigs_resp
            .get("result")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for sig in sigs.iter().take(3) {
            let signature = match sig.get("signature").and_then(|v| v.as_str()) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => continue,
            };
            let err = sig.get("err").filter(|v| !v.is_null());
            if err.is_some() {
                continue; // Failed transaction
            }

            let confirmation_status = sig
                .get("confirmationStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("processed");

            // Step 2: Get transaction details.
            let tx_resp: serde_json::Value = client
                .post(&self.config.solana_rpc_url)
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "getTransaction",
                    "params": [signature, {"maxSupportedTransactionVersion": 0}]
                }))
                .send()
                .await?
                .json()
                .await?;

            let tx = match tx_resp.get("result") {
                Some(v) if !v.is_null() => v,
                _ => continue,
            };

            // For native SOL: compare pre/post balances of the recipient.
            // The recipient's index in the account keys tells us which balance to check.
            let meta = match tx.get("meta") {
                Some(m) if !m.is_null() => m,
                _ => continue,
            };

            let account_keys = tx
                .get("transaction")
                .and_then(|t| t.get("message"))
                .and_then(|m| m.get("accountKeys"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            // Find our address in the account keys.
            let addr_index = account_keys
                .iter()
                .position(|k| k.as_str().is_some_and(|s| s == address));

            if let Some(idx) = addr_index {
                let pre_balances = meta
                    .get("preBalances")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let post_balances = meta
                    .get("postBalances")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();

                let pre = pre_balances
                    .get(idx)
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let post = post_balances
                    .get(idx)
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);

                let received = post - pre;
                if received > 0 {
                    let confirmations = match confirmation_status {
                        "finalized" => 32,
                        "confirmed" => 16,
                        _ => 1,
                    };
                    return Ok(Some(TxInfo {
                        tx_hash: signature,
                        confirmations,
                        value: received.to_string(),
                    }));
                }
            }
        }

        Ok(None)
    }

    /// Check for `SPL` token transfers to an Associated Token Account.
    ///
    /// Uses `getSignaturesForAddress` + `getTransaction` and inspects
    /// `preTokenBalances` / `postTokenBalances` for the `ATA`.
    #[allow(clippy::too_many_lines)]
    async fn check_sol_spl(&self, ata_address: &str, _mint: &str) -> Result<Option<TxInfo>> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;

        let sigs_resp: serde_json::Value = client
            .post(&self.config.solana_rpc_url)
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getSignaturesForAddress",
                "params": [ata_address, {"limit": 5}]
            }))
            .send()
            .await?
            .json()
            .await?;

        let sigs = sigs_resp
            .get("result")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for sig in sigs.iter().take(3) {
            let signature = match sig.get("signature").and_then(|v| v.as_str()) {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => continue,
            };
            if sig.get("err").is_some_and(|v| !v.is_null()) {
                continue;
            }

            let confirmation_status = sig
                .get("confirmationStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("processed");

            let tx_resp: serde_json::Value = client
                .post(&self.config.solana_rpc_url)
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "getTransaction",
                    "params": [signature, {"maxSupportedTransactionVersion": 0}]
                }))
                .send()
                .await?
                .json()
                .await?;

            let tx = match tx_resp.get("result") {
                Some(v) if !v.is_null() => v,
                _ => continue,
            };

            let meta = match tx.get("meta") {
                Some(m) if !m.is_null() => m,
                _ => continue,
            };

            // Check token balance changes for our ATA.
            let pre_tokens = meta
                .get("preTokenBalances")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let post_tokens = meta
                .get("postTokenBalances")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            // Find the ATA's balance change.
            for post_bal in &post_tokens {
                let account_index: usize = post_bal
                    .get("accountIndex")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|i| usize::try_from(i).ok())
                    .unwrap_or(usize::MAX);

                let post_amount = post_bal
                    .get("uiTokenAmount")
                    .and_then(|a| a.get("amount"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse::<u128>().ok())
                    .unwrap_or(0);

                let pre_amount = pre_tokens
                    .iter()
                    .find(|pb| {
                        pb.get("accountIndex")
                            .and_then(serde_json::Value::as_u64)
                            .is_some_and(|i| {
                                usize::try_from(i).unwrap_or(usize::MAX) == account_index
                            })
                    })
                    .and_then(|pb| {
                        pb.get("uiTokenAmount")
                            .and_then(|a| a.get("amount"))
                            .and_then(serde_json::Value::as_str)
                            .and_then(|s| s.parse::<u128>().ok())
                    })
                    .unwrap_or(0);

                let received = post_amount.saturating_sub(pre_amount);
                if received > 0 {
                    let confirmations = match confirmation_status {
                        "finalized" => 32,
                        "confirmed" => 16,
                        _ => 1,
                    };
                    return Ok(Some(TxInfo {
                        tx_hash: signature,
                        confirmations,
                        value: received.to_string(),
                    }));
                }
            }
        }

        Ok(None)
    }
}

/// Idempotently generate and send the branded invoice for an order.
///
/// Stand-alone (lives in the worker crate because the poller cannot depend on
/// the HTTP layer's `AppState`). The HTTP-layer invoice helper delegates the
/// same logic; this duplicate is kept minimal and shares `InvoiceSender`.
///
/// `locale` is the customer's preferred language (from `orders.locale`).
/// Used for both the body render and the subject line.
async fn send_invoice_async(
    invoice_sender: &Arc<crate::InvoiceSender>,
    order_id: Uuid,
    locale: &str,
    pool: &sqlx::PgPool,
) -> Result<()> {
    let repo = OrderRepo::new(pool.clone());

    if repo.invoice_number_for(order_id).await?.is_some() {
        tracing::debug!(order_id = %order_id, "Order already invoiced — skipping (poller)");
        return Ok(());
    }

    let order = repo
        .find_by_id(order_id)
        .await?
        .context("Order not found while sending invoice")?;
    let items = repo.get_items(order_id).await?;
    let invoice_number = OrderRepo::invoice_number_for_order_number(&order.order_number);

    let invoice_data = invoice_sender.build_from_order(&invoice_number, &order, &items);
    let pdf_bytes = invoice_sender.generate_pdf(&invoice_data)?;
    let token_str = order.secure_token.to_string();
    // Use the locale passed by the caller (looked up from the order tuple or
    // spawned-task capture) rather than re-reading `order.locale`, so the
    // function's contract is consistent and the param isn't dead.
    invoice_sender
        .send_invoice_email(&invoice_data, &pdf_bytes, &token_str, locale)
        .await?;

    if let Err(e) = repo.mark_invoice_sent(order_id, &invoice_number).await {
        tracing::warn!(
            error = %e,
            order_id = %order_id,
            invoice_number = %invoice_number,
            "Invoice email sent (poller) but failed to persist invoice_number"
        );
    }

    tracing::info!(
        order_id = %order_id,
        invoice_number = %invoice_number,
        "Invoice generated and delivered (poller)"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poller_config_default() {
        let config = PollerConfig::default();
        assert_eq!(config.interval_secs, 60);
        assert_eq!(config.expiry_minutes, 15);
        assert_eq!(config.mempool_api_url, "https://mempool.space/api");
        assert_eq!(config.liquid_api_url, "https://blockstream.info/liquid/api");
        assert_eq!(config.etherscan_api_url, "https://api.etherscan.io/api");
        assert_eq!(config.solana_rpc_url, "https://api.mainnet-beta.solana.com");
    }

    #[test]
    fn token_contract_lookup_ethereum() {
        assert_eq!(
            token_contracts::get_contract("usdt", "ethereum"),
            Some(token_contracts::ETH_USDT)
        );
        assert_eq!(
            token_contracts::get_contract("usdc", "ethereum"),
            Some(token_contracts::ETH_USDC)
        );
        // Default network (empty string) should fall back to Ethereum.
        assert_eq!(
            token_contracts::get_contract("usdt", ""),
            Some(token_contracts::ETH_USDT)
        );
    }

    #[test]
    fn token_contract_lookup_unknown_returns_none() {
        assert_eq!(token_contracts::get_contract("usdt", "cardano"), None);
        assert_eq!(token_contracts::get_contract("doge", "ethereum"), None);
    }

    #[test]
    fn poller_config_serde_roundtrip() {
        let config = PollerConfig {
            interval_secs: 30,
            expiry_minutes: 30,
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let de: PollerConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.interval_secs, de.interval_secs);
        assert_eq!(config.liquid_api_url, de.liquid_api_url);
    }

    #[test]
    fn poller_config_clone() {
        let config = PollerConfig::default();
        let cloned = config.clone();
        assert_eq!(config.interval_secs, cloned.interval_secs);
    }

    #[test]
    fn poller_config_debug() {
        let config = PollerConfig::default();
        assert!(format!("{config:?}").contains("PollerConfig"));
    }

    #[test]
    fn tx_info_fields() {
        let tx = TxInfo {
            tx_hash: "abc".into(),
            confirmations: 3,
            value: "100".into(),
        };
        assert_eq!(tx.tx_hash, "abc");
        assert_eq!(tx.confirmations, 3);
    }

    #[test]
    fn tx_info_serde() {
        let tx = TxInfo {
            tx_hash: "def".into(),
            confirmations: 12,
            value: "500".into(),
        };
        let json = serde_json::to_string(&tx).unwrap();
        let de: TxInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(tx.tx_hash, de.tx_hash);
        assert_eq!(tx.value, de.value);
    }
}
