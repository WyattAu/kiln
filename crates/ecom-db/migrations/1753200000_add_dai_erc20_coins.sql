-- Add dai and erc20 to the crypto_coin enum type
ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'dai';
ALTER TYPE crypto_coin ADD VALUE IF NOT EXISTS 'erc20';
