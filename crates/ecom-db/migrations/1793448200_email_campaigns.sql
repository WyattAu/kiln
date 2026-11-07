-- Email campaigns (M2 retention stack): draft -> send via EmailSender
-- to marketing-consented users (excluding suppressed emails).

CREATE TABLE IF NOT EXISTS email_campaigns (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name            text NOT NULL,
    subject         text NOT NULL,
    body_html       text NOT NULL,
    status          text NOT NULL DEFAULT 'draft'
                    CHECK (status IN ('draft', 'sending', 'sent', 'failed')),
    recipient_count integer NOT NULL DEFAULT 0,
    created_at      timestamptz NOT NULL DEFAULT now(),
    sent_at         timestamptz
);

CREATE INDEX IF NOT EXISTS idx_email_campaigns_status
    ON email_campaigns (status, created_at DESC);
