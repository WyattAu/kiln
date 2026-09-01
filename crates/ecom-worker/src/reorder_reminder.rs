//! Reorder reminder worker.
//!
//! Periodically scans for customers who have ordered a consumable product at
//! least twice, calculates the median days between their orders for each
//! variant, and sends a loyalty-gesture digest when it has been >= 75% of
//! their median cycle since their last order.
//!
//! Each digest carries the customer's **stable** loyalty code (the `r1_…`
//! code from the referral system, default 20% off, 30-day validity window)
//! minted-or-recharged via [`ensure_referral_code`] — one recognizable code
//! per customer across every window, refreshed to a fresh validity window
//! and a reset usage slate each time. The code is anchored to the customer's
//! email in `reorder_loyalty_codes` only AFTER a successful send, and
//! `find_reorder_candidates` gates on that anchor — so a failed send
//! retries cleanly next cycle, and a customer receives at most ONE reorder
//! email per promo window (the cooldown kills the per-variant "time to
//! reorder" spam). Per-variant dedup via `reorder_reminders` still prevents
//! repeats within a cycle.

#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use anyhow::Result;
use chrono::{Duration, Utc};
use ecom_db::referral::ensure_referral_code;
use ecom_db::repositories::order_repo::OrderRepo;
use ecom_email::money;
use ecom_email::templates::{self, EmailGlobals};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;

use crate::email_queue::EmailSender;
use crate::feature_check::is_cycle_enabled;
use crate::promo_mint::format_discount_percent;
use crate::worker_lock::WorkerLock;

/// Configuration for the reorder reminder worker.
#[derive(Debug, Clone)]
pub struct ReorderReminderConfig {
    /// How often to run (seconds). Default: `86_400` (24 hours).
    pub interval_secs: u64,
    /// HMAC secret used to sign the one-click unsubscribe link (`JWT_SECRET`).
    /// Empty = omit the opt-out link from the email.
    pub unsubscribe_secret: String,
    /// Discount percent of the loyalty promo. Default: 20.
    pub discount_pct: Decimal,
    /// Validity of the loyalty promo window, in days. Default: 30.
    pub promo_valid_days: i64,
    /// `REFERRAL_ENCRYPTION_KEY`: required to mint/recharge the customer's
    /// stable `r1_…` loyalty code. Empty = the worker skips its cycle.
    pub referral_encryption_key: String,
}

impl Default for ReorderReminderConfig {
    fn default() -> Self {
        Self {
            interval_secs: 86_400,
            unsubscribe_secret: String::new(),
            discount_pct: Decimal::new(20, 0),
            promo_valid_days: 30,
            referral_encryption_key: String::new(),
        }
    }
}

/// Maximum product rows in one digest; the rest collapse into a
/// "+N more favourites" line.
const MAX_DIGEST_ITEMS: usize = 5;

/// Human label for "time since the last order", localised per customer.
/// Spans under 14 days use day keys; longer spans convert to weeks. The
/// i18n engine has no plural rules, so the singular/plural key is chosen
/// here and the result is a pre-rendered string.
// `{n}` / `{count}` are i18n template placeholders, not format args — the
// lint's `format!("{{n}}")` workaround just trips `useless_format` instead.
#[allow(clippy::literal_string_with_formatting_args)]
fn last_ordered_label(last_order_date: chrono::DateTime<Utc>, locale: &str) -> String {
    let days = (Utc::now() - last_order_date).num_days().max(1);
    let (key, n) = if days < 14 {
        (
            if days == 1 {
                "reorder_last_ordered_days_one"
            } else {
                "reorder_last_ordered_days_many"
            },
            days,
        )
    } else {
        let weeks = days / 7;
        (
            if weeks == 1 {
                "reorder_last_ordered_weeks_one"
            } else {
                "reorder_last_ordered_weeks_many"
            },
            weeks,
        )
    };
    ecom_email::i18n::lookup(locale, key).replace("{n}", &n.to_string())
}

/// First character of a product name, uppercased, for the email's
/// initial-letter image placeholder.
fn initial_letter(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default()
}

/// Localised "+N more favourites" line for items beyond the digest cap.
/// Empty when nothing exceeds the cap. Singular/plural key chosen here.
#[allow(clippy::literal_string_with_formatting_args)] // placeholder, not a format arg
fn more_items_label(extra: usize, locale: &str) -> String {
    if extra == 0 {
        return String::new();
    }
    let key = if extra == 1 {
        "reorder_more_items_one"
    } else {
        "reorder_more_items_many"
    };
    ecom_email::i18n::lookup(locale, key).replace("{count}", &extra.to_string())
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

        if self.config.unsubscribe_secret.is_empty() {
            tracing::warn!(
                "UNSUBSCRIBE_SECRET not configured — marketing emails will omit unsubscribe links (CAN-SPAM/GDPR risk)"
            );
        }

        // Consume the immediate first tick: don't burst a full reminder pass
        // at boot (avoids the restart -> heavy cycle -> OOM -> restart loop).
        interval.tick().await;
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

        // The loyalty gesture reuses the customer's stable referral code;
        // without the encryption key we can neither mint nor recharge it, so
        // skip the cycle entirely instead of sending a code-less email.
        if self.config.referral_encryption_key.is_empty() {
            tracing::debug!(
                "No referral encryption key configured, skipping reorder reminder cycle"
            );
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
            let c0 = group[0];
            let locale = c0.locale.clone();
            // Per-customer locale + currency: every row shares the most recent
            // order's values, so one digest renders in one language/currency.
            let customer_globals = self.email_globals.with_locale(locale.clone());
            let rate = c0.fx_rate_locked;
            let display_currency = &c0.display_currency;

            // Mint-or-recharge the customer's stable loyalty code. Every
            // candidate has a paid order, so the payment pipeline already
            // minted their `r1_…` code; this call refreshes it to a fresh
            // validity window with the loyalty discount (and resets usage) —
            // the same recognizable code in every digest. The candidate
            // query gates on "no unexpired code exists for this email", so
            // this is always a fresh window.
            let Some(pct) = self.config.discount_pct.to_u8() else {
                tracing::error!(
                    email = %email,
                    discount_pct = %self.config.discount_pct,
                    "Reorder loyalty discount must be a whole number of percent"
                );
                continue;
            };
            let Some(issued) = ensure_referral_code(
                &self.pool,
                email,
                &self.config.referral_encryption_key,
                pct,
                Some(self.config.promo_valid_days),
            )
            .await?
            else {
                tracing::warn!(email = %email, "Failed to mint reorder loyalty promo");
                continue;
            };

            let items: Vec<templates::ReorderDigestItemData> = group
                .iter()
                .take(MAX_DIGEST_ITEMS)
                .map(|c| templates::ReorderDigestItemData {
                    product_name: c.product_name.clone(),
                    variant_name: c.variant_name.clone(),
                    product_slug: c.product_slug.clone(),
                    image_url: c.image_url.clone(),
                    image_initial: initial_letter(&c.product_name),
                    price: money::format_money(c.price_gbp * rate, display_currency, &locale),
                    last_ordered_label: last_ordered_label(c.last_order_date, &locale),
                })
                .collect();
            let more_label =
                more_items_label(group.len().saturating_sub(MAX_DIGEST_ITEMS), &locale);

            let unsubscribe_url = ecom_email::unsubscribe::marketing_unsubscribe_url(
                email,
                &self.config.unsubscribe_secret,
                &self.email_globals.base_url,
            );

            let data = templates::ReorderReminderDigestData {
                first_name: c0.first_name.clone(),
                items,
                more_label,
                promo_code: issued.code.clone(),
                discount_percent: format_discount_percent(self.config.discount_pct),
                // The recharge opened the window from "now", so the expiry
                // shown in the email matches the promo row's valid_until.
                promo_expiry: (Utc::now() + Duration::days(self.config.promo_valid_days))
                    .format("%d %b %Y")
                    .to_string(),
                unsubscribe_url,
            };

            let subject = ecom_email::i18n::subject(
                &customer_globals.locale,
                "subject_reorder_digest",
                &[("percent", &data.discount_percent)],
            );

            match templates::render(
                templates::template_names::REORDER_REMINDER_DIGEST,
                &data,
                &customer_globals,
            ) {
                Ok(html) => match sender.send(email, &subject, &html).await {
                    Ok(()) => {
                        // Anchor the loyalty code AFTER a successful send: a
                        // failed send leaves no trace and retries next cycle,
                        // while the anchor (plus the query gate) guarantees at
                        // most one digest per promo window.
                        if let Err(e) = repo
                            .upsert_reorder_loyalty_code(email, issued.promo_code_id)
                            .await
                        {
                            tracing::error!(
                                email = %email,
                                error = %e,
                                "Failed to record reorder loyalty code; next cycle may duplicate"
                            );
                        }
                        // Record the reminder per variant so we don't send
                        // another for this cycle. On mark failure the gate
                        // still suppresses duplicates (the email was sent).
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
                            promo_code = %issued.code,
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
        assert_eq!(config.discount_pct, Decimal::new(20, 0));
        assert_eq!(config.promo_valid_days, 30);
        assert_eq!(config.referral_encryption_key, "");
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
            display_currency: "GBP".into(),
            fx_rate_locked: Decimal::ONE,
            price_gbp: Decimal::new(3499, 2),
            image_url: None,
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
    fn last_ordered_label_days_and_weeks() {
        let now = chrono::Utc::now();
        assert_eq!(
            last_ordered_label(now - Duration::days(1), "en"),
            "Last ordered 1 day ago"
        );
        assert_eq!(
            last_ordered_label(now - Duration::days(5), "en"),
            "Last ordered 5 days ago"
        );
        // Under 14 days the label stays in days; 14+ converts to weeks.
        assert_eq!(
            last_ordered_label(now - Duration::days(7), "en"),
            "Last ordered 7 days ago"
        );
        assert_eq!(
            last_ordered_label(now - Duration::days(14), "en"),
            "Last ordered 2 weeks ago"
        );
        assert_eq!(
            last_ordered_label(now - Duration::days(21), "en"),
            "Last ordered 3 weeks ago"
        );
    }

    #[test]
    fn last_ordered_label_clamps_today_to_one_day() {
        // An order placed minutes ago must not render as "0 days ago".
        assert_eq!(
            last_ordered_label(chrono::Utc::now() - Duration::minutes(10), "en"),
            "Last ordered 1 day ago"
        );
    }

    #[test]
    fn initial_letter_uppercases_first_char() {
        assert_eq!(initial_letter("TB-500"), "T");
        assert_eq!(initial_letter("bpc-157"), "B");
        assert_eq!(initial_letter(""), "");
    }

    #[test]
    fn more_items_label_singular_plural_and_empty() {
        assert_eq!(more_items_label(0, "en"), "");
        assert_eq!(more_items_label(1, "en"), "+1 more favourite");
        assert_eq!(more_items_label(3, "en"), "+3 more favourites");
        assert_eq!(more_items_label(2, "sv"), "+2 ytterligare favoriter");
    }

    #[test]
    fn reorder_reminder_config_clone() {
        let config = ReorderReminderConfig {
            interval_secs: 3600,
            unsubscribe_secret: String::new(),
            ..ReorderReminderConfig::default()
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
