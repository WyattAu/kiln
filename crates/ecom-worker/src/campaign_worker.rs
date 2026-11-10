//! Campaign dispatch worker (M2 retention stack).
//!
//! Polls for campaigns whose `scheduled_at` has come due and sends them
//! to the marketing-consented audience through the kernel `EmailSender`
//! queue. Status lifecycle: `scheduled` -> `sending` -> `sent`/`failed`.
//!
//! Single-instance by assumption: the `mark_sending_scheduled` CAS
//! (`status = 'scheduled'` guard) makes concurrent dispatches safe, but
//! running two workers would still split the batch. Deploy one.

use std::time::Duration;

use chrono::Utc;
use sqlx::PgPool;

use ecom_db::repositories::campaign_repo::CampaignRepo;

/// Subject/body with the attached promo code rendered in.
///
/// `{{promo_code}}` placeholders are substituted everywhere; when the
/// body has no placeholder, a checkout block is appended so the code
/// always reaches the reader.
#[must_use]
pub fn render_campaign(
    subject: &str,
    body_html: &str,
    promo_code: Option<&str>,
) -> (String, String) {
    match promo_code {
        Some(code) => {
            let subj = subject.replace("{{promo_code}}", code);
            let body = if body_html.contains("{{promo_code}}") {
                body_html.replace("{{promo_code}}", code)
            } else {
                format!(
                    "{body_html}<p style=\"margin-top:24px\">Use code <strong>{code}</strong> at checkout.</p>"
                )
            };
            (subj, body)
        }
        None => (subject.to_string(), body_html.to_string()),
    }
}

/// Configuration for the campaign dispatch worker.
#[derive(Debug, Clone)]
pub struct CampaignWorkerConfig {
    /// How often to poll for due campaigns (seconds). Default: 60.
    pub interval_secs: u64,
    /// Max campaigns dispatched per cycle. Default: 10.
    pub batch_size: i64,
}

impl Default for CampaignWorkerConfig {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            batch_size: 10,
        }
    }
}

/// The campaign dispatch worker.
#[derive(Clone)]
pub struct CampaignWorker {
    pool: PgPool,
    sender: crate::EmailSender,
    config: CampaignWorkerConfig,
}

impl CampaignWorker {
    /// Create a new campaign dispatch worker.
    #[must_use]
    pub const fn new(
        pool: PgPool,
        sender: crate::EmailSender,
        config: CampaignWorkerConfig,
    ) -> Self {
        Self {
            pool,
            sender,
            config,
        }
    }

    /// Run the dispatch loop forever. Call from the composition root
    /// alongside the other workers.
    pub async fn run(&self) {
        loop {
            if let Err(e) = self.dispatch_cycle().await {
                tracing::error!(error = %e, "campaign dispatch cycle failed");
            }
            tokio::time::sleep(Duration::from_secs(self.config.interval_secs)).await;
        }
    }

    /// One dispatch cycle: claim due campaigns and send each.
    ///
    /// # Errors
    ///
    /// Propagates store errors (claim query failures); per-campaign
    /// send failures are logged and counted, not fatal.
    pub async fn dispatch_cycle(&self) -> anyhow::Result<()> {
        let now = Utc::now();
        let repo = CampaignRepo::new(self.pool.clone());
        let due = repo
            .list_due_scheduled(now, i64::from(self.config.batch_size))
            .await?;

        for campaign in due {
            // CAS: only one dispatcher claims a scheduled campaign.
            let claimed = repo
                .mark_sending_scheduled(campaign.id)
                .await
                .map_err(|e| anyhow::anyhow!("claim {}: {e}", campaign.id))?;
            if !claimed {
                continue;
            }

            let recipients = repo
                .marketing_recipients(&campaign.segment)
                .await
                .map_err(|e| anyhow::anyhow!("recipients {}: {e}", campaign.id))?;
            let recipient_count = i32::try_from(recipients.len()).unwrap_or(i32::MAX);

            let mut sent = 0u32;
            let mut failed = 0u32;
            let (subject, body_html) = render_campaign(
                &campaign.subject,
                &campaign.body_html,
                campaign.promo_code.as_deref(),
            );
            for recipient in &recipients {
                match self
                    .sender
                    .send(&recipient.email, &subject, &body_html)
                    .await
                {
                    Ok(()) => sent += 1,
                    Err(e) => {
                        failed += 1;
                        tracing::warn!(
                            campaign = %campaign.id,
                            recipient = %recipient.email,
                            error = %e,
                            "campaign email failed"
                        );
                    }
                }
            }

            repo.mark_sent(campaign.id, recipient_count)
                .await
                .map_err(|e| anyhow::anyhow!("mark sent {}: {e}", campaign.id))?;
            if failed > 0 {
                repo.mark_failed(campaign.id)
                    .await
                    .map_err(|e| anyhow::anyhow!("mark failed {}: {e}", campaign.id))?;
            }

            tracing::info!(
                campaign = %campaign.id,
                recipients = recipient_count,
                sent = sent,
                failed = failed,
                "campaign dispatched"
            );
        }
        Ok(())
    }
}
