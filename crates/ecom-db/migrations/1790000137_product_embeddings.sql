-- Semantic dish search (Wave S).
--
-- products.embedding: pgvector column (384 dims = all-minilm-l6-v2,
-- the local Ollama embedding model on the deployment host). NULL =
-- not yet embedded; the search endpoint falls back to trigram for
-- un-embedded catalogs, so the column is additive and safe.
--
-- Backfill: POST /admin/search/backfill (ops, incremental — embeds
-- only rows where embedding IS NULL).

ALTER TABLE public.products
    ADD COLUMN IF NOT EXISTS embedding vector(384);

CREATE INDEX IF NOT EXISTS idx_products_embedding
    ON public.products USING ivfflat (embedding vector_cosine_ops)
    WITH (lists = 100);
