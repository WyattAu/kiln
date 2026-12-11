-- Lease-backed ownership claim for subscription billing side effects.
ALTER TABLE subscription_cycles
    ADD COLUMN IF NOT EXISTS processing_claimed_at TIMESTAMPTZ;

CREATE INDEX IF NOT EXISTS idx_subscription_cycles_processing_claim
    ON subscription_cycles (processing_claimed_at)
    WHERE order_id IS NULL;
