//! Post-delivery review request worker.
//!
//! 14 days after an order's shipment is marked `delivered`, send ONE
//! review-request email per order (featuring the highest-value line),
//! deep-linking to `{storefront}/products/{slug}#reviews`. Feeds the
//! `product_reviews` table and lights up the `aggregateRating` schema
//! that PDPs already render.
//!
//! Dedup and gates (no dedicated table needed — see `docs/seo/`
//! `REVIEW_NUDGE_SPEC.md` "check first" note):
//! - Send audit: the send path writes `email_log` rows with
//!   `template_name = 'review_nudge'` + `order_id`, and the candidate
//!   query excludes orders nudged within 90 days.
//! - Already reviewed: orders with a review row (guest via `order_id`,
//!   registered via `user_id`) are excluded.
//! - Marketing opt-out: `email_suppressions` respected.
//! - Anonymized/hash-protected emails excluded.
//!
//! Pattern mirrors [`crate::reorder_reminder`]: interval loop with
//! first-tick consume, distributed lock, sender pre-check, feature flag.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use anyhow::Result;
use sqlx::PgPool;
use tokio::time;
use uuid::Uuid;

use crate::email_queue::EmailSender;
use crate::feature_check::is_cycle_enabled;
use crate::worker_lock::WorkerLock;

/// Configuration for the review nudge worker.
#[derive(Debug, Clone)]
pub struct ReviewNudgeConfig {
    /// How often to run (seconds). Default: `86_400` (24 hours).
    pub interval_secs: u64,
    /// HMAC secret for the one-click unsubscribe link (`JWT_SECRET`).
    /// Empty = omit the opt-out link from the email.
    pub unsubscribe_secret: String,
}

impl Default for ReviewNudgeConfig {
    fn default() -> Self {
        Self {
            interval_secs: 86_400,
            unsubscribe_secret: String::new(),
        }
    }
}

/// One order due for a review nudge, featuring its highest-value line.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReviewNudgeCandidate {
    /// The order being nudged (dedup anchor in `email_log`).
    pub order_id: uuid::Uuid,
    /// Customer email (suppression-checked upstream).
    pub email: String,
    /// Customer first name for the greeting.
    pub first_name: String,
    /// Order locale for email rendering.
    pub locale: String,
    /// Featured product name (highest-value line of the order).
    pub product_name: String,
    /// Featured variant name.
    pub variant_name: String,
    /// Product slug for the `#reviews` deep link.
    pub product_slug: String,
    /// Order secure token — the review CTA links to the tokenized order
    /// page (`/order/{token}?review=1`), where the form actually accepts
    /// the guest's submission. The product-page anchor cannot authenticate
    /// a guest (verified-purchase reviews require the token or a JWT), so
    /// linking straight to `/products/{slug}#reviews` dead-ends for guest
    /// customers.
    pub secure_token: Uuid,
}

/// The review nudge worker.
#[derive(Clone)]
pub struct ReviewNudgeWorker {
    pool: PgPool,
    config: ReviewNudgeConfig,
    sender: Option<EmailSender>,
    email_globals: Option<Arc<ecom_email::templates::EmailGlobals>>,
    worker_lock: Option<WorkerLock>,
}

static REVIEW_NUDGE_TEMPLATE: &str = "review_nudge";

impl ReviewNudgeWorker {
    /// Create a new review nudge worker.
    pub const fn new(pool: PgPool, config: ReviewNudgeConfig) -> Self {
        Self {
            pool,
            config,
            sender: None,
            email_globals: None,
            worker_lock: None,
        }
    }

    /// Set the email sender.
    #[must_use]
    pub fn with_sender(mut self, sender: EmailSender) -> Self {
        self.sender = Some(sender);
        self
    }

    /// Set the email globals (locale-aware rendering + storefront base URL).
    #[must_use]
    pub fn with_email_globals(mut self, globals: Arc<ecom_email::templates::EmailGlobals>) -> Self {
        self.email_globals = Some(globals);
        self
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the review nudge worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            "Starting review nudge worker"
        );

        // Consume the immediate first tick: no full pass at boot.
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Some(ref lock) = self.worker_lock
                && !lock
                    .try_acquire("review_nudge", self.config.interval_secs * 2)
                    .await
                    .unwrap_or(false)
            {
                tracing::debug!("review_nudge: lock held by another instance, skipping");
                continue;
            }

            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Review nudge worker cycle failed");
            }

            if let Some(ref lock) = self.worker_lock {
                lock.release("review_nudge").await;
            }
        }
    }

    /// Execute one review nudge cycle. Returns the number of emails sent.
    pub async fn run_cycle(&self) -> Result<u64> {
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping review nudge cycle");
            return Ok(0);
        };
        let Some(ref globals) = self.email_globals else {
            tracing::debug!("No email globals configured, skipping review nudge cycle");
            return Ok(0);
        };

        if !is_cycle_enabled(&self.pool, "review_nudge", true).await? {
            tracing::info!("Review nudge emails disabled via feature flag, skipping cycle");
            return Ok(0);
        }

        let candidates = self.find_candidates().await?;
        if candidates.is_empty() {
            return Ok(0);
        }
        tracing::info!(
            count = candidates.len(),
            "Review nudge: processing candidates"
        );

        let mut sent = 0u64;
        for c in &candidates {
            let customer_globals = globals.with_locale(c.locale.clone());
            // Tokenized order link: the order page renders the review form
            // for eligible statuses; `?review=1` scrolls it into view.
            let review_url = format!(
                "{}/order/{}?review=1#review",
                customer_globals.storefront_base_url.trim_end_matches('/'),
                c.secure_token
            );
            let unsubscribe_url = ecom_email::unsubscribe::marketing_unsubscribe_url(
                &c.email,
                &self.config.unsubscribe_secret,
                &customer_globals.base_url,
            );
            let data = ecom_email::templates::ReviewNudgeData {
                first_name: c.first_name.clone(),
                product_name: c.product_name.clone(),
                variant_name: c.variant_name.clone(),
                review_url,
                unsubscribe_url,
            };
            let subject = ecom_email::i18n::subject(
                &customer_globals.locale,
                "subject_review_nudge",
                &[("product", &c.product_name)],
            );

            match ecom_email::templates::render(
                ecom_email::templates::template_names::REVIEW_NUDGE,
                &data,
                &customer_globals,
            ) {
                Ok(html) => {
                    // send_for_order threads order_id + template_name into
                    // the email_log row — which IS the dedup gate, so a
                    // successful send is self-recording.
                    match sender
                        .send_for_order(
                            c.order_id,
                            &c.email,
                            &subject,
                            &html,
                            REVIEW_NUDGE_TEMPLATE,
                        )
                        .await
                    {
                        Ok(()) => {
                            tracing::info!(
                                email = %c.email,
                                order_id = %c.order_id,
                                product = %c.product_name,
                                "Review nudge sent"
                            );
                            sent += 1;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, order_id = %c.order_id, "Failed to send review nudge");
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to render review nudge template");
                }
            }
        }

        if sent > 0 {
            tracing::info!(sent, "Review nudge cycle complete");
        }
        Ok(sent)
    }

    /// Orders delivered 14+ days ago whose featured line has no review from
    /// the customer and no nudge in the last 90 days. See module docs.
    async fn find_candidates(&self) -> Result<Vec<ReviewNudgeCandidate>, sqlx::Error> {
        sqlx::query_as::<_, ReviewNudgeCandidate>(
            r"SELECT DISTINCT ON (o.id)
                   o.id AS order_id,
                   o.email,
                   o.first_name,
                   o.locale,
                   oi.product_name,
                   oi.variant_name,
                   p.slug AS product_slug,
                   o.secure_token
                 FROM orders o
                 JOIN LATERAL (
                   SELECT oi.product_name, oi.variant_name, oi.price, oi.quantity,
                          oi.product_variant_id
                   FROM order_items oi
                   WHERE oi.order_id = o.id
                   ORDER BY (oi.price * oi.quantity) DESC
                   LIMIT 1
                 ) oi ON true
                 JOIN product_variants pv ON pv.id = oi.product_variant_id AND pv.is_active
                 JOIN products p ON p.id = pv.product_id
                 WHERE o.status IN ('paid', 'processing', 'shipped', 'delivered')
                   AND o.email NOT LIKE '%@anonymized.local'
                   AND o.email NOT LIKE 'sha256:%'
                   AND EXISTS (
                       SELECT 1 FROM shipments s
                       WHERE s.order_id = o.id AND s.status = 'delivered'
                         AND s.delivered_at IS NOT NULL
                         AND s.delivered_at < now() - interval '14 days')
                   -- Already reviewed this order (guest flow ties the review
                   -- row to the order via order_id).
                   AND NOT EXISTS (SELECT 1 FROM product_reviews pr WHERE pr.order_id = o.id)
                   -- Registered customer already reviewed this product
                   -- under their account.
                   AND NOT EXISTS (
                       SELECT 1 FROM product_reviews pr
                       JOIN users u ON u.id = pr.user_id
                       WHERE u.email = o.email AND pr.product_id = p.id)
                   -- Respect one-click marketing opt-out (email level).
                   AND NOT EXISTS (SELECT 1 FROM email_suppressions es WHERE lower(es.email) = lower(o.email))
                   -- At most one nudge per order per 90 days (audit-backed).
                   AND NOT EXISTS (
                       SELECT 1 FROM email_log el
                       WHERE el.template_name = 'review_nudge'
                         AND el.order_id = o.id
                         AND el.sent_at > now() - interval '90 days')
                 ORDER BY o.id",
        )
        .fetch_all(&self.pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_nudge_config_default() {
        let config = ReviewNudgeConfig::default();
        assert_eq!(config.interval_secs, 86_400);
        assert_eq!(config.unsubscribe_secret, "");
    }

    #[test]
    fn review_nudge_config_clone_and_debug() {
        let config = ReviewNudgeConfig {
            interval_secs: 3_600,
            unsubscribe_secret: "s3cret".into(),
        };
        let cloned = config.clone();
        assert_eq!(cloned.interval_secs, 3_600);
        assert!(format!("{config:?}").contains("ReviewNudgeConfig"));
    }

    #[test]
    fn template_name_matches_registration() {
        // The email_log dedup gate keys on this exact string; the template
        // registry key must match so log queries and sends agree.
        assert_eq!(REVIEW_NUDGE_TEMPLATE, "review_nudge");
        assert_eq!(
            ecom_email::templates::template_names::REVIEW_NUDGE,
            REVIEW_NUDGE_TEMPLATE
        );
    }

    #[test]
    fn subject_resolves_product_placeholder() {
        let s = ecom_email::i18n::subject("en", "subject_review_nudge", &[("product", "BPC-157")]);
        assert!(s.contains("BPC-157"), "subject missing product: {s}");
        assert!(
            !s.contains("{product}"),
            "placeholder not interpolated: {s}"
        );
    }

    #[test]
    fn i18n_review_nudge_keys_present_all_locales() {
        // 11 locales must carry the full key set — the parity contract the
        // messages.json edit must uphold.
        const LOCALES: [&str; 11] = [
            "en", "sv", "de", "fr", "es", "it", "nl", "da", "no", "fi", "pl",
        ];
        const KEYS: [&str; 6] = [
            "subject_review_nudge",
            "preheader_review_nudge",
            "review_nudge_intro",
            "review_nudge_ask",
            "review_nudge_cta",
            "review_nudge_note",
        ];
        for loc in LOCALES {
            for key in KEYS {
                let v = ecom_email::i18n::lookup(loc, key);
                assert!(!v.is_empty(), "{loc}/{key} empty");
                assert!(!v.contains("REVIEW_NUDGE"), "{loc}/{key} unresolved");
            }
        }
    }
}
