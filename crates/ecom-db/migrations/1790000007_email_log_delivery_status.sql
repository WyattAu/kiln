-- Provider delivery outcomes for the email audit log, updated by the
-- Resend webhook (email.delivered / bounced / complained / delayed).
-- NULL means no event received yet.
ALTER TABLE email_log
    ADD COLUMN IF NOT EXISTS delivery_status TEXT,
    ADD COLUMN IF NOT EXISTS bounce_reason TEXT;
