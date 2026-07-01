//! Reorder reminder worker.
//!
//! Periodically scans for customers who have ordered a consumable product at
//! least twice, calculates the median days between their orders for each
//! variant, and sends a reminder email when it has been >= 75% of their median
//! cycle since their last order. At most one reminder is sent per cycle
//! (deduplicated via the `reorder_reminders` table).

#![allow(clippy::too_many_lines)]

use anyhow::Result;
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_email::templates;
use sqlx::PgPool;
use std::collections::HashMap;
use std::time::Duration as StdDuration;
use tokio::time;

use crate::email_queue::EmailSender;

/// Configuration for the reorder reminder worker.
#[derive(Debug, Clone)]
pub struct ReorderReminderConfig {
    /// How often to run (seconds). Default: `86_400` (24 hours).
    pub interval_secs: u64,
}

impl Default for ReorderReminderConfig {
    fn default() -> Self {
        Self {
            interval_secs: 86_400,
        }
    }
}

/// The reorder reminder worker.
#[derive(Clone)]
pub struct ReorderReminderWorker {
    pool: PgPool,
    config: ReorderReminderConfig,
    sender: Option<EmailSender>,
    base_url: String,
}

impl ReorderReminderWorker {
    /// Create a new reorder reminder worker.
    #[must_use]
    pub const fn new(pool: PgPool, config: ReorderReminderConfig, base_url: String) -> Self {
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

    /// Run the reorder reminder worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting reorder reminder worker"
        );

        loop {
            interval.tick().await;
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Reorder reminder worker cycle failed");
            }
        }
    }

    /// Execute one reorder reminder cycle.
    pub async fn run_cycle(&self) -> Result<u64> {
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping reorder reminder cycle");
            return Ok(0);
        };

        let repo = OrderRepo::new(self.pool.clone());
        let candidates = repo.find_reorder_candidates().await?;

        if candidates.is_empty() {
            return Ok(0);
        }

        tracing::info!(
            count = candidates.len(),
            "Reorder reminder: processing candidates"
        );

        let mut sent = 0u64;
        for candidate in &candidates {
            let data = templates::ReorderReminderData {
                first_name: candidate.first_name.clone(),
                product_name: candidate.product_name.clone(),
                variant_name: candidate.variant_name.clone(),
                product_slug: candidate.product_slug.clone(),
                base_url: self.base_url.clone(),
            };

            let mut ctx = HashMap::new();
            ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
            ctx.insert(
                "product_name".to_string(),
                serde_json::json!(data.product_name),
            );
            ctx.insert(
                "variant_name".to_string(),
                serde_json::json!(data.variant_name),
            );
            ctx.insert(
                "product_slug".to_string(),
                serde_json::json!(data.product_slug),
            );
            ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

            let subject = format!(
                "Time to reorder {} ({})",
                data.product_name, data.variant_name
            );

            match templates::render(templates::template_names::REORDER_REMINDER, &ctx) {
                Ok(html) => match sender.send(&candidate.email, &subject, &html).await {
                    Ok(()) => {
                        // Record the reminder so we don't send another for this cycle.
                        if let Err(e) = repo
                            .mark_reorder_sent(
                                &candidate.email,
                                candidate.product_variant_id,
                                candidate.last_order_date,
                            )
                            .await
                        {
                            tracing::warn!(
                                email = %candidate.email,
                                error = %e,
                                "Failed to record reorder reminder"
                            );
                        }

                        tracing::info!(
                            email = %candidate.email,
                            product_variant_id = %candidate.product_variant_id,
                            "Reorder reminder sent"
                        );
                        sent += 1;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Failed to send reorder reminder email");
                    }
                },
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to render reorder reminder template");
                }
            }
        }

        if sent > 0 {
            tracing::info!(sent, "Reorder reminder cycle complete");
        }

        Ok(sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_reminder_config_default() {
        let config = ReorderReminderConfig::default();
        assert_eq!(config.interval_secs, 86_400);
    }

    #[test]
    fn reorder_reminder_config_clone() {
        let config = ReorderReminderConfig {
            interval_secs: 3600,
        };
        let cloned = config.clone();
        assert_eq!(config.interval_secs, cloned.interval_secs);
    }

    #[test]
    fn reorder_reminder_config_debug() {
        let config = ReorderReminderConfig::default();
        assert!(format!("{config:?}").contains("ReorderReminderConfig"));
    }
}
