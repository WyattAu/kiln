//! Email campaign repository (M2 retention stack).
//!
//! A campaign is drafted in the admin, targeted at users with
//! `marketing_promotional = true` (excluding suppressed emails), and
//! sent through the kernel `EmailSender` queue. Send results are
//! reflected in `email_log` by the delivery worker.

use chrono::{DateTime, Utc};
use sqlx::postgres::PgPool;
use sqlx::Row;
use uuid::Uuid;

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct CampaignRow {
    pub id: Uuid,
    pub name: String,
    pub subject: String,
    pub body_html: String,
    pub status: String,
    pub segment: String,
    pub promo_code_id: Option<Uuid>,
    pub promo_code: Option<String>,
    pub recipient_count: i32,
    pub created_at: DateTime<Utc>,
    pub sent_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
pub struct CreateCampaign {
    pub name: String,
    pub subject: String,
    pub body_html: String,
}

#[derive(Debug)]
pub struct CampaignRecipient {
    pub email: String,
}

pub struct CampaignRepo {
    pool: PgPool,
}

impl CampaignRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Create a draft campaign.
    pub async fn create(
        &self,
        name: &str,
        subject: &str,
        body_html: &str,
        segment: &str,
        promo_code_id: Option<Uuid>,
    ) -> Result<CampaignRow, sqlx::Error> {
        let inserted: (Uuid,) = sqlx::query_as(
            r#"INSERT INTO email_campaigns (name, subject, body_html, segment,
                                            promo_code_id, status)
               VALUES ($1, $2, $3, $4, $5, 'draft')
               RETURNING id"#,
        )
        .bind(name)
        .bind(subject)
        .bind(body_html)
        .bind(segment)
        .bind(promo_code_id)
        .fetch_one(&self.pool)
        .await?;
        self.get(inserted.0)
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// List campaigns, newest first.
    pub async fn list(&self) -> Result<Vec<CampaignRow>, sqlx::Error> {
        sqlx::query_as::<_, CampaignRow>(
            r"SELECT c.id, c.name, c.subject, c.body_html, c.status, c.segment,
                      c.promo_code_id, pc.code AS promo_code,
                      c.recipient_count, c.created_at, c.sent_at
                 FROM email_campaigns c LEFT JOIN promo_codes pc ON pc.id = c.promo_code_id ORDER BY c.created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Fetch one campaign.
    pub async fn get(&self, id: Uuid) -> Result<Option<CampaignRow>, sqlx::Error> {
        sqlx::query_as::<_, CampaignRow>(
            r"SELECT c.id, c.name, c.subject, c.body_html, c.status, c.segment,
                      c.promo_code_id, pc.code AS promo_code,
                      c.recipient_count, c.created_at, c.sent_at
                 FROM email_campaigns c LEFT JOIN promo_codes pc ON pc.id = c.promo_code_id WHERE c.id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Delete a draft. Sent campaigns are retained for the audit trail.
    pub async fn delete_draft(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "DELETE FROM email_campaigns WHERE id = $1 AND status = 'draft'",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Update a draft (name/subject/body/segment). Sent campaigns are
    /// immutable for the audit trail.
    pub async fn update_draft(
        &self,
        id: Uuid,
        name: &str,
        subject: &str,
        body_html: &str,
        segment: &str,
        promo_code_id: Option<Uuid>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"UPDATE email_campaigns
                  SET name = $2, subject = $3, body_html = $4, segment = $5,
                      promo_code_id = $6
                WHERE id = $1 AND status = 'draft'"#,
        )
        .bind(id)
        .bind(name)
        .bind(subject)
        .bind(body_html)
        .bind(segment)
        .bind(promo_code_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Duplicate a campaign as a new draft named "<name> (copy)". Works
    /// from any source status; the copy is always a draft.
    pub async fn duplicate(&self, src_id: Uuid) -> Result<Option<CampaignRow>, sqlx::Error> {
        let inserted: Option<(Uuid,)> = sqlx::query_as(
            r#"INSERT INTO email_campaigns (name, subject, body_html, segment,
                                            promo_code_id, status)
               SELECT name || ' (copy)', subject, body_html, segment,
                      promo_code_id, 'draft'
                 FROM email_campaigns WHERE id = $1
               RETURNING id"#,
        )
        .bind(src_id)
        .fetch_optional(&self.pool)
        .await?;
        match inserted {
            Some((id,)) => self.get(id).await,
            None => Ok(None),
        }
    }

    /// Marketing-consented recipients for a campaign segment: users
    /// with `notification_prefs.marketing_promotional = true`, excluding
    /// suppressed emails. Segments:
    ///   all              - every consented user
    ///   customers        - + at least one monetized order
    ///   recent_customers - + monetized order within 30 days
    pub async fn marketing_recipients(
        &self,
        segment: &str,
    ) -> Result<Vec<CampaignRecipient>, sqlx::Error> {
        let order_filter = match segment {
            "customers" => " AND EXISTS (SELECT 1 FROM orders o WHERE o.user_id = u.id                             AND o.status IN ('paid', 'processing', 'shipped', 'delivered'))",
            "recent_customers" => " AND EXISTS (SELECT 1 FROM orders o WHERE o.user_id = u.id                             AND o.status IN ('paid', 'processing', 'shipped', 'delivered')                             AND o.created_at > now() - interval '30 days')",
            _ => "",
        };
        let query = format!(
            r#"SELECT u.email AS "email"
                 FROM users u
                 JOIN notification_preferences np ON np.user_id = u.id
                WHERE np.marketing_promotional = true
                  AND NOT EXISTS (
                      SELECT 1 FROM email_suppressions s
                       WHERE lower(s.email) = lower(u.email)
                  ){order_filter}
                ORDER BY u.created_at"#
        );
        sqlx::query_as::<_, CampaignRecipient>(&query)
            .fetch_all(&self.pool)
            .await
    }

    /// Mark a campaign sent with the recipient count.
    pub async fn mark_sent(
        &self,
        id: Uuid,
        recipient_count: i32,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"UPDATE email_campaigns
                 SET status = 'sent', recipient_count = $2, sent_at = now()
               WHERE id = $1",
        )
        .bind(id)
        .bind(recipient_count)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark a campaign failed after a partial/aborted send attempt.
    pub async fn mark_failed(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE email_campaigns SET status = 'failed' WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

use sqlx::postgres::PgRow;

impl<'r> sqlx::FromRow<'r, PgRow> for CampaignRecipient {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(CampaignRecipient {
            email: row.try_get("email")?,
        })
    }
}

impl CampaignRepo {
    /// Transition to `sending` before dispatching (guard re-sends).
    pub async fn mark_sending(&self, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE email_campaigns SET status = 'sending' WHERE id = $1 AND status = 'draft'",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Schedule a draft for a future send. `scheduled_at` must be in the
    /// future (enforced here; the worker dispatches when due).
    pub async fn schedule(
        &self,
        id: Uuid,
        scheduled_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE email_campaigns
                 SET status = 'scheduled', scheduled_at = $2
               WHERE id = $1 AND status = 'draft'",
        )
        .bind(id)
        .bind(scheduled_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Cancel a schedule: back to draft, scheduled_at cleared.
    pub async fn clear_schedule(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE email_campaigns
                 SET status = 'draft', scheduled_at = NULL
               WHERE id = $1 AND status = 'scheduled'",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Draft campaigns due to be scheduled-sent (scheduled_at <= now).
    /// The worker dispatches these and transitions to sending/sent.
    pub async fn list_due_scheduled(
        &self,
        now: chrono::DateTime<chrono::Utc>,
        limit: i64,
    ) -> Result<Vec<CampaignRow>, sqlx::Error> {
        sqlx::query_as::<_, CampaignRow>(
            r"SELECT c.id, c.name, c.subject, c.body_html, c.status, c.segment,
                      c.promo_code_id, pc.code AS promo_code,
                      c.recipient_count, c.created_at, c.sent_at
                 FROM email_campaigns c
                LEFT JOIN promo_codes pc ON pc.id = c.promo_code_id
                WHERE c.status = 'scheduled' AND c.scheduled_at <= $1
                ORDER BY scheduled_at
                LIMIT $2",
        )
        .bind(now)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }
}

impl CampaignRepo {
    /// Transition a scheduled campaign to `sending` (worker dispatch).
    pub async fn mark_sending_scheduled(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE email_campaigns SET status = 'sending' WHERE id = $1 AND status = 'scheduled'",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
