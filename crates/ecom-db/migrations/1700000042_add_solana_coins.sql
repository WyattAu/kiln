-- Add Solana coin types to the crypto_coin enum.
-- SOL (native), sol_usdt (SPL), sol_usdc (SPL).
-- These require a DB restart or apply_schema_patches fallback because
-- ALTER TYPE ... ADD VALUE cannot run inside a transaction in older Postgres.

ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol';
ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol_usdt';
ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'sol_usdc';
