-- Migration: Enhance review system
-- Adds verified purchase tracking, helpful votes, review images,
-- admin responses, and optimized indexes.

-- Add new columns to product_reviews
ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS verified_purchase BOOLEAN DEFAULT false;
ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS helpful_count INTEGER DEFAULT 0;
ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS images JSONB DEFAULT '[]'::jsonb;
ALTER TABLE product_reviews ADD COLUMN IF NOT EXISTS response TEXT;

-- Composite index for efficient product review listing (most common query pattern)
CREATE INDEX IF NOT EXISTS idx_reviews_product_created ON product_reviews(product_id, created_at DESC);

-- Index for admin moderation queue
CREATE INDEX IF NOT EXISTS idx_reviews_pending ON product_reviews(is_approved, created_at DESC) WHERE is_approved = false;

-- Index for verified purchase lookups
CREATE INDEX IF NOT EXISTS idx_reviews_verified ON product_reviews(product_id, verified_purchase) WHERE verified_purchase = true;

