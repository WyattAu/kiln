-- Migration: Enhanced full-text search with trigram support
-- Adds pg_trgm extension, updates search vector trigger to include category,
-- and creates trigram index for typo-tolerant autocomplete search.

-- Enable trigram extension for typo-tolerant search
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Update the search vector trigger to include category in the search index
CREATE OR REPLACE FUNCTION public.products_search_vector_update() RETURNS trigger AS $$
BEGIN
  NEW.search_vector :=
    setweight(to_tsvector('english', COALESCE(NEW.name, '')), 'A') ||
    setweight(to_tsvector('english', COALESCE(NEW.description, '')), 'B') ||
    setweight(to_tsvector('english', COALESCE(NEW.category, '')), 'C') ||
    setweight(to_tsvector('english', COALESCE(NEW.short_description, '')), 'D');
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- Recreate trigger to fire on category changes too
DROP TRIGGER IF EXISTS products_search_vector_trigger ON public.products;
CREATE TRIGGER products_search_vector_trigger
  BEFORE INSERT OR UPDATE OF name, description, short_description, category ON public.products
  FOR EACH ROW EXECUTE FUNCTION public.products_search_vector_update();

-- Recreate the GIN index (drop first to avoid duplicates)
DROP INDEX IF EXISTS idx_products_search;
CREATE INDEX IF NOT EXISTS idx_products_search ON public.products USING GIN (search_vector);

-- Trigram GIN index for typo-tolerant similarity search on product names
CREATE INDEX IF NOT EXISTS idx_products_name_trgm ON public.products USING GIN (name gin_trgm_ops);

-- Trigram GIN index on category for category-based autocomplete
CREATE INDEX IF NOT EXISTS idx_products_category_trgm ON public.products USING GIN (category gin_trgm_ops);
