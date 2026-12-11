-- GDPR data retention columns
-- Adds metadata columns to support automated data retention policies.

ALTER TABLE users ADD COLUMN IF NOT EXISTS data_retention_expires_at TIMESTAMPTZ;
ALTER TABLE orders ADD COLUMN IF NOT EXISTS anonymized_at TIMESTAMPTZ;

-- Index for the data retention worker to efficiently find orders that need anonymization
CREATE INDEX IF NOT EXISTS idx_orders_created_at_retention
    ON orders (created_at)
    WHERE anonymized_at IS NULL;

-- Index for efficient notification queue cleanup
CREATE INDEX IF NOT EXISTS idx_notification_queue_created_at
    ON notification_queue (created_at);

-- Index for efficient audit log archival
CREATE INDEX IF NOT EXISTS idx_audit_logs_created_at
    ON audit_logs (created_at);
