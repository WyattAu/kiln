//! Subscription billing worker.
//!
//! Periodically:
//! 1. Finds active subscriptions due for billing
//! 2. Creates subscription cycle records and orders
//! 3. Handles dunning for failed payments (`past_due` -> `expired`)
//! 4. Resumes paused subscriptions when `paused_until` expires

#![allow(clippy::too_many_lines)]

use anyhow::{Context, Result};
use chrono::Utc;
use ecom_db::repositories::order_repo::OrderRepo;
use sqlx::PgPool;
use std::time::Duration;
use tokio::time;
use uuid::Uuid;

use crate::notifications::NotificationService;
use crate::worker_lock::WorkerLock;

/// Configuration for the subscription worker.
#[derive(Debug, Clone)]
pub struct SubscriptionWorkerConfig {
    /// How often the worker runs (in seconds). Default: 300 (5 min).
    pub interval_secs: u64,
    /// Max subscriptions to bill per cycle. Default: 50.
    pub batch_size: i64,
    /// Max dunning retries before expiry. Default: 3.
    pub max_dunning_retries: i32,
}

impl Default for SubscriptionWorkerConfig {
    fn default() -> Self {
        Self {
            interval_secs: 300,
            batch_size: 50,
            max_dunning_retries: 3,
        }
    }
}

/// The subscription billing worker.
#[derive(Clone)]
pub struct SubscriptionWorker {
    pool: PgPool,
    config: SubscriptionWorkerConfig,
    notifications: Option<std::sync::Arc<NotificationService>>,
    gc_access_token: String,
    gc_environment: String,

    worker_lock: Option<WorkerLock>,
}

impl SubscriptionWorker {
    /// Create a new subscription worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: SubscriptionWorkerConfig) -> Self {
        Self {
            pool,
            config,
            notifications: None,
            gc_access_token: String::new(),
            gc_environment: String::new(),
            worker_lock: None,
        }
    }

    /// Create a subscription worker with notification support.
    #[must_use]
    pub const fn with_notifications(
        pool: PgPool,
        config: SubscriptionWorkerConfig,
        notifications: std::sync::Arc<NotificationService>,
    ) -> Self {
        Self {
            pool,
            config,
            notifications: Some(notifications),
            gc_access_token: String::new(),
            gc_environment: String::new(),
            worker_lock: None,
        }
    }

    /// Set `GoCardless` credentials for mandate-based recurring billing.
    #[must_use]
    pub fn with_gocardless(mut self, access_token: String, environment: String) -> Self {
        self.gc_access_token = access_token;
        self.gc_environment = environment;
        self
    }

    /// Check if `GoCardless` recurring billing is available.
    #[allow(clippy::missing_const_for_fn)]
    fn has_gocardless(&self) -> bool {
        !self.gc_access_token.is_empty()
    }

    /// Run the subscription worker loop.
    ///
    /// Runs indefinitely at the configured interval.
    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Should be spawned as a background tokio task.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(Duration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            batch_size = self.config.batch_size,
            max_dunning_retries = self.config.max_dunning_retries,
            "Starting subscription worker"
        );

        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("subscription", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("subscription: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Subscription worker cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("subscription").await;
            }
        }
    }

    /// Execute one subscription billing cycle.
    ///
    /// 1. Resume paused subscriptions past their `paused_until`
    /// 2. Bill active subscriptions due for billing
    /// 3. Process dunning for `past_due` subscriptions
    pub async fn run_cycle(&self) -> Result<()> {
        tracing::info!("Starting subscription billing cycle");

        let resumed = self.resume_subscriptions().await?;
        let billed = self.bill_due_subscriptions().await?;
        let dunned = self.process_dunning().await?;

        tracing::info!(
            resumed,
            billed,
            dunned,
            "Subscription billing cycle complete"
        );

        Ok(())
    }

    /// Resume paused subscriptions whose `paused_until` has passed.
    async fn resume_subscriptions(&self) -> Result<u64> {
        let resumable =
            ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone())
                .find_resumable(self.config.batch_size)
                .await
                .context("Failed to find resumable subscriptions")?;

        let mut count = 0u64;
        let repo =
            ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone());

        for sub in &resumable {
            match repo.resume(sub.id).await {
                Ok(_) => {
                    tracing::info!(
                        subscription_id = %sub.id,
                        "Resumed paused subscription"
                    );
                    count += 1;
                }
                Err(e) => {
                    tracing::error!(
                        subscription_id = %sub.id,
                        error = %e,
                        "Failed to resume subscription"
                    );
                }
            }
        }

        Ok(count)
    }

    /// Bill active subscriptions that are due (`next_cycle_at` <= now).
    ///
    /// For each due subscription:
    /// 1. Create a `subscription_cycle` record
    /// 2. Create an order with the locked price
    /// 3. Mark the cycle as paid (invoice sent)
    /// 4. Advance `next_cycle_at`
    ///
    /// Strategy B: Crypto invoice per cycle. The order is created with
    /// `pending_payment` status and the customer pays via the existing
    /// payment pipeline.
    async fn bill_due_subscriptions(&self) -> Result<u64> {
        let due = ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone())
            .find_due_for_billing(self.config.batch_size)
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "find_due_for_billing query failed (non-fatal, will retry next cycle)");
                anyhow::anyhow!("Failed to find due subscriptions: {e}")
            })?;

        let mut count = 0u64;
        let repo =
            ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone());

        for sub in &due {
            match self.bill_single_subscription(&repo, sub).await {
                Ok(()) => count += 1,
                Err(e) => {
                    tracing::error!(
                        subscription_id = %sub.id,
                        error = %e,
                        "Failed to bill subscription"
                    );
                }
            }
        }

        Ok(count)
    }

    /// Bill a single subscription: create cycle + order, advance `next_cycle_at`.
    async fn bill_single_subscription(
        &self,
        repo: &ecom_db::repositories::subscription_repo::SubscriptionRepo,
        sub: &ecom_db::repositories::subscription_repo::SubscriptionRow,
    ) -> Result<()> {
        // 1. Get next cycle number
        let cycle_number = repo
            .next_cycle_number(sub.id)
            .await
            .context("Failed to get next cycle number")?;

        // 2. Create cycle record
        let cycle = repo
            .create_cycle(sub.id, cycle_number)
            .await
            .context("Failed to create subscription cycle")?;

        // Claim the cycle before creating any order or provider side effect.
        // This closes the concurrent-worker race around cycle creation.
        if !repo
            .claim_cycle_for_billing(cycle.id)
            .await
            .context("Failed to claim subscription cycle")?
        {
            tracing::info!(
                subscription_id = %sub.id,
                cycle_number,
                "Subscription cycle already claimed or linked — skipping duplicate"
            );
            return Ok(());
        }

        // 3. Create order for this cycle
        let order_id = match self.create_cycle_order(sub, cycle_number).await {
            Ok(order_id) => order_id,
            Err(error) => {
                let _ = repo.clear_cycle_billing_claim(cycle.id).await;
                return Err(error).context("Failed to create cycle order");
            }
        };

        // 3a. If subscription has a GoCardless mandate, create payment automatically
        let mut gc_payment_ok = true;
        if let (Some(mandate_id), true) = (&sub.gocardless_mandate_id, self.has_gocardless()) {
            match self
                .create_gocardless_cycle_payment(sub, order_id, mandate_id)
                .await
            {
                Ok(gc_payment_id) => {
                    tracing::info!(
                        subscription_id = %sub.id,
                        order_id = %order_id,
                        gc_payment_id = %gc_payment_id,
                        "Created GoCardless recurring payment"
                    );
                }
                Err(e) => {
                    gc_payment_ok = false;
                    tracing::warn!(
                        subscription_id = %sub.id,
                        error = %e,
                        "Failed to create GoCardless payment"
                    );
                    // Mark subscription past_due so dunning can handle it
                    let repo = ecom_db::repositories::subscription_repo::SubscriptionRepo::new(
                        self.pool.clone(),
                    );
                    if let Err(de) = repo.mark_past_due(sub.id).await {
                        tracing::warn!(
                            subscription_id = %sub.id,
                            error = %de,
                            "Failed to mark subscription past_due after GC failure"
                        );
                    }
                }
            }
        }

        // 4. Mark cycle as paid and advance next_cycle_at.
        // For mandate subscriptions: only advance on successful charge — if
        // the charge failed, the subscription is past_due and will retry.
        // For non-mandate (crypto) subscriptions: always advance (invoice sent).
        let should_advance = gc_payment_ok || sub.gocardless_mandate_id.is_none();
        if should_advance {
            repo.mark_cycle_paid(cycle.id, order_id)
                .await
                .context("Failed to mark cycle as paid")?;

            // 5. Advance next_cycle_at
            repo.advance_next_cycle(sub.id)
                .await
                .context("Failed to advance next cycle")?;
        }

        tracing::info!(
            subscription_id = %sub.id,
            cycle_number,
            order_id = %order_id,
            "Billed subscription cycle"
        );

        // 6. Send notification if available
        if let Some(ref notifications) = self.notifications {
            // Fetch customer email + name and product details for the invoice email
            let email_result =
                ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone())
                    .find_invoice_email_info(order_id, sub.id)
                    .await
                    .ok()
                    .flatten();

            if let Some((
                email,
                first_name,
                product_name,
                variant_name,
                quantity,
                price,
                order_number,
                order_token,
            )) = email_result
            {
                let total = format!(
                    "£{:.2}",
                    rust_decimal::Decimal::from(quantity)
                        * price.parse::<rust_decimal::Decimal>().unwrap_or_default()
                );
                // Look up the customer's locale from their most recent order
                // so the subscription invoice is in their preferred language.
                // Falls back to "en" for first-time customers with no prior
                // orders. One extra SELECT per cycle (5min cadence) is cheap.
                let locale = ecom_db::repositories::order_repo::OrderRepo::new(self.pool.clone())
                    .find_locale_by_email(&email)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| {
                        // First-time subscribers (no prior order) trigger this every
                        // 5-minute cycle until their first order is created. Demoted
                        // from `warn!` to `debug!` to avoid noise; the fallback to
                        // English is correct behavior, not a fault.
                        tracing::debug!(
                            subscription_id = %sub.id,
                            email = %email,
                            "No prior order locale for subscriber; falling back to en"
                        );
                        "en".to_string()
                    });
                // The cycle order is billed now — payment is due immediately,
                // so the invoice's due date is today (matches the "Pay Now" CTA).
                let due_date = chrono::Utc::now().format("%d %b %Y").to_string();
                if let Err(e) = notifications
                    .send_subscription_invoice(
                        &email,
                        &first_name,
                        &product_name,
                        &variant_name,
                        cycle_number,
                        &total,
                        &due_date,
                        &order_number,
                        &order_token,
                        &locale,
                    )
                    .await
                {
                    tracing::warn!(
                        subscription_id = %sub.id,
                        error = %e,
                        "Failed to send subscription invoice email"
                    );
                }
            } else {
                tracing::warn!(
                    subscription_id = %sub.id,
                    order_id = %order_id,
                    "Could not fetch subscription details for invoice email"
                );
            }
        }

        Ok(())
    }

    /// Create an order for a subscription cycle.
    ///
    /// Uses the subscription's locked price and quantity.
    /// Order is created with `pending_payment` status.
    /// Validates stock before creating the order — skips cycle if insufficient.
    async fn create_cycle_order(
        &self,
        sub: &ecom_db::repositories::subscription_repo::SubscriptionRow,
        cycle_number: i32,
    ) -> Result<uuid::Uuid> {
        // Validate stock before creating the order.
        let stock: Option<i32> = sqlx::query_scalar(
            "SELECT stock FROM product_variants WHERE id = $1 AND is_active = true",
        )
        .bind(sub.variant_id)
        .fetch_optional(&self.pool)
        .await
        .context("Failed to query variant stock")?;

        let available = stock.unwrap_or(0);
        if available < sub.quantity {
            tracing::warn!(
                subscription_id = %sub.id,
                variant_id = %sub.variant_id,
                requested = sub.quantity,
                available,
                "Subscription cycle skipped — insufficient stock"
            );
            return Err(anyhow::anyhow!(
                "Insufficient stock for subscription cycle (requested {}, available {})",
                sub.quantity,
                available
            ));
        }

        let token = uuid::Uuid::new_v4();
        let now = Utc::now();
        let order_number = format!("KP-SUB-{}-{:04}", now.format("%Y%m%d"), cycle_number);

        let total = sub.price_locked * rust_decimal::Decimal::from(sub.quantity);

        let order_repo = OrderRepo::new(self.pool.clone());
        let order_id = order_repo
            .create_subscription_cycle_order(&order_number, total, token, sub.user_id)
            .await
            .context("Failed to insert subscription cycle order")?;

        order_repo
            .create_subscription_cycle_order_item(order_id, sub.quantity, sub.variant_id)
            .await
            .context("Failed to insert subscription cycle order item")?;

        Ok(order_id)
    }

    /// Create a `GoCardless` payment for a subscription cycle using an existing mandate.
    ///
    /// This enables automatic recurring Direct Debit billing without
    /// requiring the customer to manually pay each cycle.
    async fn create_gocardless_cycle_payment(
        &self,
        sub: &ecom_db::repositories::subscription_repo::SubscriptionRow,
        order_id: Uuid,
        mandate_id: &str,
    ) -> Result<String, anyhow::Error> {
        let total = sub.price_locked * rust_decimal::Decimal::from(sub.quantity);
        let charge_date = chrono::Utc::now().date_naive() + chrono::Duration::days(5);

        // Fetch order number for reference
        let order_number = OrderRepo::new(self.pool.clone())
            .find_order_number_by_id(order_id)
            .await
            .context("Failed to get order number")?;

        let api_base = if self.gc_environment == "sandbox" {
            "https://api-sandbox.gocardless.com"
        } else {
            "https://api.gocardless.com"
        };

        let pence: i64 = (total * rust_decimal::Decimal::from(100))
            .try_into()
            .unwrap_or(0);

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .connect_timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        // Idempotency key prevents double-charges if the worker retries after a
        // network blip. GoCardless deduplicates on this key within a 24h window.
        let idempotency_key = format!("sub-{}-cycle-{}", sub.id, sub.next_cycle_at.timestamp());
        let resp = client
            .post(format!("{api_base}/payments"))
            .header("Authorization", format!("Bearer {}", self.gc_access_token))
            .header("GoCardless-Version", "2015-07-06")
            .header("Accept", "application/json")
            .header("Idempotency-Key", &idempotency_key)
            .json(&serde_json::json!({
                "payments": {
                    "amount": pence,
                    "currency": "GBP",
                    "charge_date": charge_date.format("%Y-%m-%d").to_string(),
                    "reference": order_number,
                    "links": { "mandate": mandate_id }
                }
            }))
            .send()
            .await
            .context("GoCardless API request failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("GoCardless API returned {status}: {body}");
        }

        let gc_resp: serde_json::Value = resp
            .json()
            .await
            .context("Failed to parse GoCardless response")?;

        let gc_payment_id = gc_resp["payments"]["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing payment ID in GoCardless response"))?
            .to_string();
        let gc_status = gc_resp["payments"]["status"]
            .as_str()
            .unwrap_or("pending_submission")
            .to_string();

        // Store the payment record
        ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone())
            .insert_gocardless_mandate_payment(
                order_id,
                &gc_payment_id,
                mandate_id,
                total,
                &gc_status,
                charge_date,
            )
            .await
            .context("Failed to store GoCardless payment record")?;

        Ok(gc_payment_id)
    }

    /// Process dunning for `past_due` subscriptions.
    ///
    /// - Subscriptions with `retry_count` >= `max_dunning_retries` -> expired
    /// - Others -> increment `retry_count` (next cycle will retry billing)
    async fn process_dunning(&self) -> Result<u64> {
        let past_due =
            ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone())
                .find_past_due(self.config.batch_size)
                .await
                .context("Failed to find past_due subscriptions")?;

        let mut count = 0u64;
        let repo =
            ecom_db::repositories::subscription_repo::SubscriptionRepo::new(self.pool.clone());

        for sub in &past_due {
            // Find the latest failed cycle for this subscription
            let cycles = repo
                .get_cycles(sub.id)
                .await
                .context("Failed to get subscription cycles")?;

            let latest_failed = cycles.iter().find(|c| c.failed_at.is_some());

            if let Some(cycle) = latest_failed {
                if cycle.retry_count >= self.config.max_dunning_retries {
                    // Max retries reached — expire the subscription
                    repo.mark_expired(sub.id)
                        .await
                        .context("Failed to expire subscription")?;
                    tracing::info!(
                        subscription_id = %sub.id,
                        retry_count = cycle.retry_count,
                        max_retries = self.config.max_dunning_retries,
                        "Subscription expired after max dunning retries"
                    );
                } else {
                    // Mark cycle as failed (increments retry_count)
                    repo.mark_cycle_failed(cycle.id)
                        .await
                        .context("Failed to mark cycle as failed")?;
                    tracing::info!(
                        subscription_id = %sub.id,
                        cycle_id = %cycle.id,
                        retry_count = cycle.retry_count + 1,
                        "Dunning: subscription cycle marked for retry"
                    );
                }
                count += 1;
            }
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_worker_config_default() {
        let config = SubscriptionWorkerConfig::default();
        assert_eq!(config.interval_secs, 300);
        assert_eq!(config.batch_size, 50);
        assert_eq!(config.max_dunning_retries, 3);
    }

    #[test]
    fn subscription_worker_config_clone() {
        let config = SubscriptionWorkerConfig::default();
        let cloned = config.clone();
        assert_eq!(config.interval_secs, cloned.interval_secs);
        assert_eq!(config.batch_size, cloned.batch_size);
        assert_eq!(config.max_dunning_retries, cloned.max_dunning_retries);
    }

    #[test]
    fn subscription_worker_config_debug() {
        let config = SubscriptionWorkerConfig::default();
        let debug = format!("{config:?}");
        assert!(debug.contains("SubscriptionWorkerConfig"));
    }
}
