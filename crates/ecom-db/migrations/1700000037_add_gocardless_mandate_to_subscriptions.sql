-- Add GoCardless mandate support for subscriptions
-- Allows recurring Direct Debit billing without manual payment each cycle
ALTER TABLE subscriptions ADD COLUMN IF NOT EXISTS gocardless_mandate_id text;
