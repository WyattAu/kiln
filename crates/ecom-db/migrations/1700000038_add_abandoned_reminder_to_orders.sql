-- Track abandoned cart reminder emails sent for pending orders
ALTER TABLE orders ADD COLUMN IF NOT EXISTS abandoned_reminder_sent_at timestamptz;
