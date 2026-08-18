//! Abandoned cart recovery worker.
//!
//! Finds orders stuck in `pending_payment` status for >24 hours
//! and sends a reminder email to the customer.

#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use anyhow::Result;
use chrono::{Duration, Utc};
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_email::templates::{self, EmailGlobals};
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;

use crate::email_queue::EmailSender;
use crate::feature_check::is_cycle_enabled;
use crate::worker_lock::WorkerLock;

/// Configuration for the abandoned cart worker.
#[derive(Debug, Clone)]
pub struct AbandonedCartConfig {
    /// How often to check (seconds). Default: 3600 (1 hour).
    pub interval_secs: u64,
    /// Hours after which an unpaid order is considered abandoned. Default: 24.
    pub abandonment_hours: i64,
    /// Max reminders to send per run. Default: 50.
    pub batch_size: i64,
    /// HMAC secret used to sign the one-click unsubscribe link (`JWT_SECRET`).
    /// Empty = omit the opt-out link from the email.
    pub unsubscribe_secret: String,
}

impl Default for AbandonedCartConfig {
    fn default() -> Self {
        Self {
            interval_secs: 3600,
            abandonment_hours: 24,
            batch_size: 50,
            unsubscribe_secret: String::new(),
        }
    }
}

/// The abandoned cart recovery worker.
#[derive(Clone)]
pub struct AbandonedCartWorker {
    pool: PgPool,
    config: AbandonedCartConfig,
    sender: Option<EmailSender>,
    email_globals: Arc<EmailGlobals>,

    worker_lock: Option<WorkerLock>,
}

impl AbandonedCartWorker {
    /// Create a new abandoned cart worker.
    #[must_use]
    pub const fn new(
        pool: PgPool,
        config: AbandonedCartConfig,
        email_globals: Arc<EmailGlobals>,
    ) -> Self {
        Self {
            pool,
            config,
            sender: None,
            email_globals,
            worker_lock: None,
        }
    }

    /// Set the email sender.
    #[must_use]
    pub fn with_sender(mut self, sender: EmailSender) -> Self {
        self.sender = Some(sender);
        self
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the abandoned cart worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            abandonment_hours = self.config.abandonment_hours,
            "Starting abandoned cart worker"
        );

        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("abandoned_cart", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("abandoned_cart: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Abandoned cart worker cycle failed");
            }
            if let Some(ref lock) = self.worker_lock {
                lock.release("abandoned_cart").await;
            }
        }
    }

    /// Execute one abandoned cart recovery cycle.
    pub async fn run_cycle(&self) -> Result<u64> {
        // Cheap pre-check first: dev / CI instances that never wired up the
        // email sender must not hit the DB just to bail out.
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping abandoned cart cycle");
            return Ok(0);
        };

        // Feature gate: respect the admin-panel toggle on
        // `feature_overrides.feature_key = 'abandoned_cart'`. Compiled
        // default is `true` so a missing row is permissive.
        if !is_cycle_enabled(&self.pool, "abandoned_cart", true).await? {
            tracing::info!("Abandoned cart emails disabled via feature flag, skipping cycle");
            return Ok(0);
        }

        let cutoff = Utc::now() - Duration::hours(self.config.abandonment_hours);

        let order_repo = OrderRepo::new(self.pool.clone());

        // Find orders in pending_payment that are older than the cutoff
        // and haven't had a reminder sent yet.
        let orders = order_repo
            .find_abandoned_carts(cutoff, self.config.batch_size)
            .await?;

        let mut count = 0u64;
        for (order_id, order_number, email, first_name, total, token, items_str, locale) in &orders
        {
            // Parse items
            let items: Vec<templates::OrderItemData> = if items_str.is_empty() {
                Vec::new()
            } else {
                items_str
                    .split(";;")
                    .filter_map(|s| {
                        let parts: Vec<&str> = s.split('|').collect();
                        if parts.len() == 4 {
                            Some(templates::OrderItemData {
                                product_name: parts[0].to_string(),
                                variant_name: parts[1].to_string(),
                                price: parts[2].to_string(),
                                quantity: parts[3].parse().unwrap_or(1),
                                line_total: parts[3].to_string(),
                            })
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            let unsubscribe_url = ecom_email::unsubscribe::marketing_unsubscribe_url(
                email,
                &self.config.unsubscribe_secret,
                &self.email_globals.base_url,
            );
            let data = templates::AbandonedCartData {
                first_name: first_name.clone(),
                order_number: order_number.clone(),
                total: total.clone(),
                items,
                order_token: token.clone(),
                unsubscribe_url,
            };

            // Per-customer locale: the order row stores the locale that
            // was set at order creation. We build per-email globals so the
            // `t()` function and subject line use the customer's language
            // rather than the brand default.
            let customer_globals = self.email_globals.with_locale(locale.clone());

            match templates::render(
                templates::template_names::ABANDONED_CART,
                &data,
                &customer_globals,
            ) {
                Ok(html) => {
                    let subject = ecom_email::i18n::subject(
                        &customer_globals.locale,
                        "subject_abandoned_cart",
                        &[("order_number", order_number)],
                    );
                    match sender.send(email, &subject, &html).await {
                        Ok(()) => {
                            // Mark as sent
                            let _ = order_repo.mark_abandoned_reminder_sent(*order_id).await;

                            tracing::info!(
                                order_id = %order_id,
                                order_number = %order_number,
                                email = %email,
                                "Abandoned cart reminder sent"
                            );
                            count += 1;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "Failed to send abandoned cart email");
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to render abandoned cart template");
                }
            }
        }

        if count > 0 {
            tracing::info!(sent = count, "Abandoned cart cycle complete");
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_cart_config_default() {
        let config = AbandonedCartConfig::default();
        assert_eq!(config.interval_secs, 3600);
        assert_eq!(config.abandonment_hours, 24);
        assert_eq!(config.batch_size, 50);
        assert_eq!(config.unsubscribe_secret, "");
    }
}
