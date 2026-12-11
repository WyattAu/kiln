-- Campaign scheduling: drafts can be scheduled for a future send; the
-- campaign worker (ecom-worker) dispatches due campaigns.

ALTER TABLE email_campaigns ADD COLUMN IF NOT EXISTS scheduled_at timestamptz;

-- Extend the lifecycle with 'scheduled' (between draft and sending).
ALTER TABLE email_campaigns DROP CONSTRAINT email_campaigns_status_check;
ALTER TABLE email_campaigns ADD CONSTRAINT email_campaigns_status_check
    CHECK (status IN ('draft', 'scheduled', 'sending', 'sent', 'failed'));

CREATE INDEX IF NOT EXISTS idx_email_campaigns_due
    ON email_campaigns (scheduled_at)
    WHERE status = 'scheduled';
