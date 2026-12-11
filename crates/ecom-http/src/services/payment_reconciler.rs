//! Bank-rail payment reconciler.
//!
//! Fena and Wallid verification is redirect-driven: the customer's browser
//! polls `POST /fena/payment/verify` for ~30 seconds after returning from
//! the hosted checkout. When the redirect is lost (tab closed at the
//! provider) or the payment settles after the polling window (open-banking
//! lag), nothing server-side ever re-checked — orders stayed
//! `pending_payment` forever while the provider dashboard showed the money
//! received.
//!
//! This worker closes that gap: every cycle it polls every pending
//! bank-rail payment directly against the provider's status API and runs
//! the full confirmation pipeline (idempotent) on `paid`. Terminal
//! failures release the stock reservation immediately — faster and more
//! truthfully than the blind 30-minute timer. Payments older than the
//! reconciliation horizon are marked abandoned and alerted on.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

pub use crate::routes::fena::{fena_status_is_paid, fena_status_is_terminal_failure};
use crate::services::payment_pipeline;
use crate::state::AppState;

/// Reconciler configuration.
#[derive(Clone, Debug)]
pub struct ReconcilerConfig {
    /// Cycle interval.
    pub interval_secs: u64,
    /// How long a pending payment is actively reconciled before being
    /// marked abandoned.
    pub horizon_hours: i64,
}

impl Default for ReconcilerConfig {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            horizon_hours: 24,
        }
    }
}

/// Bank-rail payment reconciler (Fena + Wallid).
pub struct PaymentReconciler {
    state: Arc<AppState>,
    config: ReconcilerConfig,
    worker_lock: Option<ecom_worker::worker_lock::WorkerLock>,
}

/// Outcome of a single provider status check.
enum ProviderStatus {
    Paid,
    TerminalFailure,
    Pending,
    Unknown,
}

impl PaymentReconciler {
    /// Create a reconciler over shared app state.
    #[must_use]
    pub const fn new(state: Arc<AppState>, config: ReconcilerConfig) -> Self {
        Self {
            state,
            config,
            worker_lock: None,
        }
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: ecom_worker::worker_lock::WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the reconciliation loop. Blocks indefinitely.
    pub async fn run(&self) -> anyhow::Result<()> {
        let interval = Duration::from_secs(self.config.interval_secs);
        tracing::info!(
            interval_secs = self.config.interval_secs,
            horizon_hours = self.config.horizon_hours,
            "Bank-rail payment reconciler started (fena + wallid)"
        );
        loop {
            tokio::time::sleep(interval).await;
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("bank_rail_reconciler", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("bank_rail_reconciler: lock held elsewhere, skipping");
                continue;
            }
            if let Err(e) = self.reconcile_cycle().await {
                tracing::error!(error = %e, "bank_rail_reconciler cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("bank_rail_reconciler").await;
            }
        }
    }

    /// One reconciliation pass over both rails.
    pub async fn reconcile_cycle(&self) -> anyhow::Result<()> {
        let fena_count = self.reconcile_fena().await?;
        let wallid_count = self.reconcile_wallid().await?;
        if fena_count + wallid_count > 0 {
            tracing::info!(
                fena = fena_count,
                wallid = wallid_count,
                "Reconciler processed pending bank-rail payments"
            );
        }
        Ok(())
    }

    /// Fena pass. Returns the number of payments acted upon.
    async fn reconcile_fena(&self) -> anyhow::Result<usize> {
        let payments = self
            .state
            .fena_repo()
            .list_pending_for_reconciliation(self.config.horizon_hours)
            .await?;
        let mut acted = 0usize;
        for p in &payments {
            let outcome = self.check_fena(&p.fena_payment_id, p.amount).await;
            match outcome {
                ProviderStatus::Paid => {
                    self.state
                        .fena_repo()
                        .update_payment_status(p.id, "paid", Some(chrono::Utc::now()))
                        .await?;
                    if let Err(e) =
                        payment_pipeline::confirm_payment(&self.state, p.order_id, "Fena").await
                    {
                        // FX-drift conflicts and stock shortfalls park the
                        // order; log loudly and move on — the payment row is
                        // marked, the order needs admin eyes.
                        tracing::error!(
                            error = %e,
                            order_id = %p.order_id,
                            fena_payment_id = %p.fena_payment_id,
                            "Reconciler: Fena payment is PAID but confirm_pipeline errored — admin attention needed"
                        );
                    } else {
                        tracing::info!(
                            order_id = %p.order_id,
                            fena_payment_id = %p.fena_payment_id,
                            "Reconciler: late Fena payment CONFIRMED"
                        );
                    }
                    acted += 1;
                }
                ProviderStatus::TerminalFailure => {
                    self.state
                        .fena_repo()
                        .update_payment_status(p.id, "failed", None)
                        .await?;
                    if let Err(e) = self
                        .state
                        .stock_service()
                        .release_reservation(p.order_id)
                        .await
                    {
                        tracing::warn!(error = %e, order_id = %p.order_id, "Reconciler: failed to release stock on Fena failure");
                    }
                    tracing::info!(
                        order_id = %p.order_id,
                        fena_payment_id = %p.fena_payment_id,
                        "Reconciler: Fena payment terminal failure — stock released"
                    );
                    acted += 1;
                }
                ProviderStatus::Pending | ProviderStatus::Unknown => {
                    // Beyond the horizon: abandon + alert (order stays
                    // pending_payment; reservation worker holds stock to the
                    // aligned 24h timeout).
                    if chrono::Utc::now() - p.created_at
                        > chrono::Duration::hours(self.config.horizon_hours.saturating_sub(1))
                    {
                        self.state.fena_repo().mark_abandoned(p.id).await?;
                        tracing::error!(
                            order_id = %p.order_id,
                            fena_payment_id = %p.fena_payment_id,
                            created_at = %p.created_at,
                            "Reconciler: Fena payment past reconciliation horizon — marked ABANDONED (admin review)"
                        );
                        acted += 1;
                    }
                }
            }
        }
        Ok(acted)
    }

    /// Wallid pass. Returns the number of payments acted upon.
    async fn reconcile_wallid(&self) -> anyhow::Result<usize> {
        let payments = self
            .state
            .wallid_repo()
            .list_pending_for_reconciliation(self.config.horizon_hours)
            .await?;
        let mut acted = 0usize;
        for p in &payments {
            let Some(api_payment_id) = p.wallid_payment_id.as_deref() else {
                continue;
            };
            let outcome = self.check_wallid(api_payment_id).await;
            match outcome {
                ProviderStatus::Paid => {
                    self.state
                        .wallid_repo()
                        .mark_completed(api_payment_id, None)
                        .await?;
                    if let Err(e) = payment_pipeline::confirm_payment_allow_drift(
                        &self.state,
                        p.order_id,
                        "Wallid",
                    )
                    .await
                    {
                        tracing::error!(
                            error = %e,
                            order_id = %p.order_id,
                            wallid_payment_id = api_payment_id,
                            "Reconciler: Wallid payment is PAID but confirm_pipeline errored — admin attention needed"
                        );
                    } else {
                        tracing::info!(
                            order_id = %p.order_id,
                            wallid_payment_id = api_payment_id,
                            "Reconciler: late Wallid payment CONFIRMED"
                        );
                    }
                    acted += 1;
                }
                ProviderStatus::TerminalFailure => {
                    self.state.wallid_repo().mark_failed(api_payment_id).await?;
                    if let Err(e) = self
                        .state
                        .stock_service()
                        .release_reservation(p.order_id)
                        .await
                    {
                        tracing::warn!(error = %e, order_id = %p.order_id, "Reconciler: failed to release stock on Wallid failure");
                    }
                    tracing::info!(
                        order_id = %p.order_id,
                        wallid_payment_id = api_payment_id,
                        "Reconciler: Wallid payment terminal failure — stock released"
                    );
                    acted += 1;
                }
                ProviderStatus::Pending | ProviderStatus::Unknown => {
                    if chrono::Utc::now() - p.created_at
                        > chrono::Duration::hours(self.config.horizon_hours.saturating_sub(1))
                    {
                        self.state
                            .wallid_repo()
                            .mark_abandoned(api_payment_id)
                            .await?;
                        tracing::error!(
                            order_id = %p.order_id,
                            wallid_payment_id = api_payment_id,
                            created_at = %p.created_at,
                            "Reconciler: Wallid payment past reconciliation horizon — marked ABANDONED (admin review)"
                        );
                        acted += 1;
                    }
                }
            }
        }
        Ok(acted)
    }

    /// Live Fena status check (public API — same contract as `verify`).
    async fn check_fena(
        &self,
        fena_payment_id: &str,
        expected_amount: rust_decimal::Decimal,
    ) -> ProviderStatus {
        let config = self.state.config();
        let url = format!(
            "{}/public/payment-flow/payment/{}",
            config.fena_api_base, fena_payment_id
        );
        let client = crate::http_client::build_http_client();
        let resp = match client.get(&url).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "Reconciler: Fena status check request failed");
                return ProviderStatus::Unknown;
            }
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "Reconciler: Fena status non-200");
            return ProviderStatus::Unknown;
        }
        let body: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return ProviderStatus::Unknown,
        };
        let data = &body["data"];
        let fully = data["isFullyPaid"].as_bool().unwrap_or(false);
        let status = data["status"].as_str().unwrap_or("unknown").to_string();
        let paid_amount = data["paidAmount"].as_str().unwrap_or("0.00");
        let paid_decimal: rust_decimal::Decimal = paid_amount.parse().unwrap_or_default();
        // A non-zero paidAmount must ALSO cover the expected amount — any
        // partial payment must never confirm the order (parity with fena.rs).
        if fully
            || fena_status_is_paid(&status)
            || (paid_decimal > rust_decimal::Decimal::ZERO && paid_decimal >= expected_amount)
        {
            ProviderStatus::Paid
        } else if fena_status_is_terminal_failure(&status) {
            ProviderStatus::TerminalFailure
        } else {
            ProviderStatus::Pending
        }
    }

    /// Live Wallid status check (basic-auth status endpoint).
    async fn check_wallid(&self, api_payment_id: &str) -> ProviderStatus {
        let config = self.state.config();
        let base = if config.wallid_api_base.is_empty() {
            "https://payment-api.wallid.co/api/payment-gw/v1".to_string()
        } else {
            config.wallid_api_base.clone()
        };
        let client = crate::http_client::build_http_client();
        let resp = match client
            .get(format!("{base}/status"))
            .query(&[("apiPaymentId", api_payment_id)])
            .basic_auth(&config.wallid_api_key, Some(&config.wallid_api_secret))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "Reconciler: Wallid status check request failed");
                return ProviderStatus::Unknown;
            }
        };
        if !resp.status().is_success() {
            tracing::warn!(status = %resp.status(), "Reconciler: Wallid status non-200");
            return ProviderStatus::Unknown;
        }
        let body: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return ProviderStatus::Unknown,
        };
        let status = body["status"].as_str().unwrap_or("unknown");
        if status.eq_ignore_ascii_case("SUCCESS") {
            ProviderStatus::Paid
        } else if matches!(
            status.to_ascii_lowercase().as_str(),
            "failed" | "expired" | "cancelled" | "canceled"
        ) {
            ProviderStatus::TerminalFailure
        } else {
            ProviderStatus::Pending
        }
    }
}

/// Placeholder to keep clippy's dead-code analysis happy for the Uuid
/// import used in doc examples.
#[allow(dead_code)]
type _ReconcilerOrderId = Uuid;
