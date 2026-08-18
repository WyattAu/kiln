//! Reorder reminder worker.
//!
//! Periodically scans for customers who have ordered a consumable product at
//! least twice, calculates the median days between their orders for each
//! variant, and sends a reminder email when it has been >= 75% of their median
//! cycle since their last order. At most one reminder is sent per cycle
//! (deduplicated via the `reorder_reminders` table).

#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use anyhow::Result;
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_email::templates::{self, EmailGlobals};
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;

use crate::email_queue::EmailSender;
use crate::feature_check::is_cycle_enabled;
use crate::worker_lock::WorkerLock;

/// Configuration for the reorder reminder worker.
#[derive(Debug, Clone)]
pub struct ReorderReminderConfig {
    /// How often to run (seconds). Default: `86_400` (24 hours).
    pub interval_secs: u64,
    /// HMAC secret used to sign the one-click unsubscribe link (`JWT_SECRET`).
    /// Empty = omit the opt-out link from the email.
    pub unsubscribe_secret: String,
}

impl Default for ReorderReminderConfig {
    fn default() -> Self {
        Self {
            interval_secs: 86_400,
            unsubscribe_secret: String::new(),
        }
    }
}

/// The reorder reminder worker.
#[derive(Clone)]
pub struct ReorderReminderWorker {
    pool: PgPool,
    config: ReorderReminderConfig,
    sender: Option<EmailSender>,
    email_globals: Arc<EmailGlobals>,

    worker_lock: Option<WorkerLock>,
}

impl ReorderReminderWorker {
    /// Create a new reorder reminder worker.
    #[must_use]
    pub const fn new(
        pool: PgPool,
        config: ReorderReminderConfig,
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

    /// Run the reorder reminder worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting reorder reminder worker"
        );

        loop {
            interval.tick().await;
            // Distributed lock: skip cycle if another instance holds the lock
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("reorder_reminder", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("reorder_reminder: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Reorder reminder worker cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("reorder_reminder").await;
            }
        }
    }

    /// Execute one reorder reminder cycle.
    pub async fn run_cycle(&self) -> Result<u64> {
        // Cheap pre-check first: dev / CI instances that never wired up the
        // email sender must not hit the DB just to bail out.
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping reorder reminder cycle");
            return Ok(0);
        };

        // Feature gate: respect the admin-panel toggle on
        // `feature_overrides.feature_key = 'reorder_reminders'`. Compiled
        // default is `true` so a missing row is permissive.
        if !is_cycle_enabled(&self.pool, "reorder_reminders", true).await? {
            tracing::info!("Reorder reminder emails disabled via feature flag, skipping cycle");
            return Ok(0);
        }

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
        for (email, group) in group_by_email(&candidates) {
            // Per-customer locale: pull the customer's most recent order locale
            // so the reminder email is in the language they originally used.
            let customer_globals = self.email_globals.with_locale(group[0].locale.clone());

            let items = group
                .iter()
                .map(|c| templates::ReorderDigestItemData {
                    product_name: c.product_name.clone(),
                    variant_name: c.variant_name.clone(),
                    product_slug: c.product_slug.clone(),
                })
                .collect();

            let unsubscribe_url = ecom_email::unsubscribe::marketing_unsubscribe_url(
                email,
                &self.config.unsubscribe_secret,
                &self.email_globals.base_url,
            );

            let data = templates::ReorderReminderDigestData {
                first_name: group[0].first_name.clone(),
                items,
                unsubscribe_url,
            };

            let subject =
                ecom_email::i18n::subject(&customer_globals.locale, "subject_reorder_digest", &[]);

            match templates::render(
                templates::template_names::REORDER_REMINDER_DIGEST,
                &data,
                &customer_globals,
            ) {
                Ok(html) => match sender.send(email, &subject, &html).await {
                    Ok(()) => {
                        // Record the reminder per variant so we don't send another
                        // for this cycle.
                        for candidate in &group {
                            if let Err(e) = repo
                                .mark_reorder_sent(
                                    email,
                                    candidate.product_variant_id,
                                    candidate.last_order_date,
                                )
                                .await
                            {
                                tracing::warn!(
                                    email = %email,
                                    error = %e,
                                    "Failed to record reorder reminder"
                                );
                            }
                        }

                        tracing::info!(
                            email = %email,
                            products = group.len(),
                            "Reorder reminder digest sent"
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

/// Group reorder candidates by customer email so one digest email is sent
/// per customer instead of one email per product. Groups are sorted by email
/// for deterministic output; candidate order within a group is preserved.
fn group_by_email<'a>(
    candidates: &'a [ecom_db::repositories::order_repo::ReorderCandidate],
) -> Vec<(
    &'a str,
    Vec<&'a ecom_db::repositories::order_repo::ReorderCandidate>,
)> {
    let mut groups: Vec<(
        &'a str,
        Vec<&'a ecom_db::repositories::order_repo::ReorderCandidate>,
    )> = Vec::new();
    for c in candidates {
        if let Some((_, group)) = groups.iter_mut().find(|(email, _)| *email == c.email) {
            group.push(c);
        } else {
            groups.push((&c.email, vec![c]));
        }
    }
    groups.sort_by_key(|(email, _)| *email);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_reminder_config_default() {
        let config = ReorderReminderConfig::default();
        assert_eq!(config.interval_secs, 86_400);
        assert_eq!(config.unsubscribe_secret, "");
    }

    #[test]
    fn group_by_email_groups_and_sorts() {
        use ecom_db::repositories::order_repo::ReorderCandidate;
        let mk = |email: &str, product: &str| ReorderCandidate {
            email: email.to_string(),
            first_name: "Test".into(),
            product_variant_id: uuid::Uuid::new_v4(),
            product_name: product.to_string(),
            variant_name: "5mg".into(),
            product_slug: "slug".into(),
            last_order_date: chrono::Utc::now(),
            median_cycle_days: 30.0,
            locale: "en".into(),
        };
        let candidates = vec![mk("b@x.com", "B"), mk("a@x.com", "A1"), mk("a@x.com", "A2")];
        let groups = group_by_email(&candidates);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, "a@x.com");
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[0].1[0].product_name, "A1");
        assert_eq!(groups[1].0, "b@x.com");
    }

    #[test]
    fn reorder_reminder_config_clone() {
        let config = ReorderReminderConfig {
            interval_secs: 3600,
            unsubscribe_secret: String::new(),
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
