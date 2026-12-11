-- Add masses column to products for pre-aggregated available mass display.
-- Stores a comma-separated list of distinct mass values (e.g. "5,10,15")
-- computed from active variants, similar to display_image/display_price.
-- Used by the product catalog list/grid to show "Available Mass" without
-- JOINing product_variants on every list query.

ALTER TABLE products ADD COLUMN IF NOT EXISTS masses TEXT;
