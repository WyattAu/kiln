-- Add target_sku to promo_codes to support free-gift promos (e.g. WATER10).
ALTER TABLE promo_codes ADD COLUMN IF NOT EXISTS target_sku TEXT;
