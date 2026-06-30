//! Abandoned cart recovery worker.
//!
//! Finds orders stuck in `pending_payment` status for >24 hours
//! and sends a reminder email to the customer.

#![allow(clippy::too_many_lines)]

use anyhow::Result;
use chrono::{Duration, Utc};
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_email::templates;
use sqlx::PgPool;
use std::collections::HashMap;
use std::time::Duration as StdDuration;
use tokio::time;

use crate::email_queue::EmailSender;

/// Configuration for the abandoned cart worker.
#[derive(Debug, Clone)]
pub struct AbandonedCartConfig {
    /// How often to check (seconds). Default: 3600 (1 hour).
    pub interval_secs: u64,
    /// Hours after which an unpaid order is considered abandoned. Default: 24.
    pub abandonment_hours: i64,
    /// Max reminders to send per run. Default: 50.
    pub batch_size: i64,
}

impl Default for AbandonedCartConfig {
    fn default() -> Self {
        Self {
            interval_secs: 3600,
            abandonment_hours: 24,
            batch_size: 50,
        }
    }
}

/// The abandoned cart recovery worker.
#[derive(Clone)]
pub struct AbandonedCartWorker {
    pool: PgPool,
    config: AbandonedCartConfig,
    sender: Option<EmailSender>,
    base_url: String,
}

impl AbandonedCartWorker {
    /// Create a new abandoned cart worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: AbandonedCartConfig, base_url: String) -> Self {
        Self {
            pool,
            config,
            sender: None,
            base_url,
        }
    }

    /// Set the email sender.
    #[must_use]
    pub fn with_sender(mut self, sender: EmailSender) -> Self {
        self.sender = Some(sender);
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
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Abandoned cart worker cycle failed");
            }
        }
    }

    /// Execute one abandoned cart recovery cycle.
    pub async fn run_cycle(&self) -> Result<u64> {
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping abandoned cart cycle");
            return Ok(0);
        };

        let cutoff = Utc::now() - Duration::hours(self.config.abandonment_hours);

        let order_repo = OrderRepo::new(self.pool.clone());

        // Find orders in pending_payment that are older than the cutoff
        // and haven't had a reminder sent yet.
        let orders = order_repo
            .find_abandoned_carts(cutoff, self.config.batch_size)
            .await?;

        let mut count = 0u64;
        for (order_id, order_number, email, first_name, total, token, items_str) in &orders {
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

            let data = templates::AbandonedCartData {
                first_name: first_name.clone(),
                order_number: order_number.clone(),
                total: total.clone(),
                items,
                order_token: token.clone(),
                base_url: self.base_url.clone(),
            };

            let mut ctx = HashMap::new();
            ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
            ctx.insert(
                "order_number".to_string(),
                serde_json::json!(data.order_number),
            );
            ctx.insert("total".to_string(), serde_json::json!(data.total));
            ctx.insert("items".to_string(), serde_json::json!(data.items));
            ctx.insert(
                "order_token".to_string(),
                serde_json::json!(data.order_token),
            );
            ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

            match templates::render(templates::template_names::ABANDONED_CART, &ctx) {
                Ok(html) => {
                    let subject = format!("Complete your order - {order_number}");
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
    }
}
