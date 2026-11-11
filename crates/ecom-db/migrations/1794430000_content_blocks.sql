-- Content blocks (G-STORE-02 slice 1): ordered, typed page sections
-- editable in the admin without code.
--
-- Block types (validated per type at the admin API):
--   hero      {title, subtitle?, cta_label?, cta_href?, image_url?}
--   rich_text {html}
--   cta       {title, subtitle?, cta_label, cta_href}
--
-- The storefront renders GET /api/v1/pages/{page_key} in order; pages
-- without blocks keep their compiled storefront sections.

CREATE TABLE IF NOT EXISTS content_blocks (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    page_key   text NOT NULL,
    position   integer NOT NULL,
    block_type text NOT NULL CHECK (block_type IN ('hero', 'rich_text', 'cta')),
    payload    jsonb NOT NULL DEFAULT '{}'::jsonb,
    enabled    boolean NOT NULL DEFAULT true,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_content_blocks_page
    ON content_blocks (page_key, position);
