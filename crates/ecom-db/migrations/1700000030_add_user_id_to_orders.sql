-- Fix: user_id column was never applied because migration 1700000016 had
-- duplicate timestamps. The DB recorded add_data_retention.sql's checksum,
-- causing link_orders_to_users.sql to be silently skipped.
-- This migration uses a unique timestamp to guarantee application.
ALTER TABLE orders ADD COLUMN IF NOT EXISTS user_id UUID REFERENCES users(id) ON DELETE SET NULL;
CREATE INDEX IF NOT EXISTS idx_orders_user_id ON orders(user_id);
