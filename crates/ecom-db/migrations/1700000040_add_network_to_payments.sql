-- Add network column to payments for multi-chain support.
-- EVM-compatible chains (eth, bsc, polygon, arbitrum) share the same
-- address derivation but use different blockchain explorers for verification.
ALTER TABLE payments ADD COLUMN IF NOT EXISTS network text NOT NULL DEFAULT 'mainnet';
