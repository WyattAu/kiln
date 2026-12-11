-- SEO redirects — manages 301/302 redirects for expired domain redirects,
-- URL structure changes, and grey-hat SEO (expired domain → main domain).
-- Used by the redirect middleware to intercept requests before routing.
CREATE TABLE IF NOT EXISTS public.seo_redirects (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_path     text NOT NULL,              -- "/old-page" or full domain path
    target_path     text NOT NULL,              -- "/new-page" or absolute URL
    status_code     integer NOT NULL DEFAULT 301, -- 301 (permanent) or 302 (temporary)
    is_active       boolean NOT NULL DEFAULT true,
    hit_count       bigint NOT NULL DEFAULT 0,  -- how many times this redirect fired
    notes           text,                       -- internal notes (reason, expiry date)
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Unique constraint: only one active redirect per source path
CREATE UNIQUE INDEX IF NOT EXISTS idx_seo_redirects_source_active
    ON public.seo_redirects (source_path) WHERE is_active = true;

-- Index for fast lookup during request handling
CREATE INDEX IF NOT EXISTS idx_seo_redirects_source ON public.seo_redirects (source_path);

-- Backlink tracking — monitors external links pointing to kingstonpeptides.com.
-- Used for outreach tracking, link insertion verification, and PBN monitoring.
CREATE TABLE IF NOT EXISTS public.seo_backlinks (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_url      text NOT NULL,              -- the page linking to us
    source_domain   text NOT NULL,              -- extracted domain for grouping
    target_url      text NOT NULL,              -- the page on our site being linked to
    anchor_text     text,                       -- the anchor text of the link
    link_type       text NOT NULL DEFAULT 'dofollow', -- dofollow | nofollow | ugc | sponsored
    status          text NOT NULL DEFAULT 'active',   -- active | broken | removed | pending
    da_score        integer,                    -- domain authority of source (0-100)
    first_seen      timestamptz NOT NULL DEFAULT now(),
    last_checked    timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Index for domain-based grouping and status filtering
CREATE INDEX IF NOT EXISTS idx_seo_backlinks_domain ON public.seo_backlinks (source_domain);
CREATE INDEX IF NOT EXISTS idx_seo_backlinks_status ON public.seo_backlinks (status) WHERE status = 'active';
CREATE INDEX IF NOT EXISTS idx_seo_backlinks_target ON public.seo_backlinks (target_url);

-- SEO internal links — maps recommended internal links between pages.
-- Used by the frontend to render "Related Products" and "Related Reading" sections.
-- Source is identified by type+slug, target is identified by type+slug.
CREATE TABLE IF NOT EXISTS public.seo_internal_links (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_type     text NOT NULL,              -- "product" | "blog" | "research" | "page"
    source_slug     text NOT NULL,              -- e.g. "bpc-157" or "bpc-157-dosage-protocol"
    target_type     text NOT NULL,              -- "product" | "blog" | "research" | "page"
    target_slug     text NOT NULL,              -- e.g. "tb-500" or "bpc-157-research-overview"
    anchor_text     text NOT NULL,              -- display text for the link
    position        text NOT NULL DEFAULT 'inline', -- "inline" | "sidebar" | "footer" | "related"
    is_active       boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now()
);

-- Unique constraint: no duplicate links between same source and target
CREATE UNIQUE INDEX IF NOT EXISTS idx_seo_internal_links_unique
    ON public.seo_internal_links (source_type, source_slug, target_type, target_slug) WHERE is_active = true;

-- Index for fast lookup by source page
CREATE INDEX IF NOT EXISTS idx_seo_internal_links_source
    ON public.seo_internal_links (source_type, source_slug) WHERE is_active = true;

-- SEO glossary — research terms and definitions for the glossary page.
-- Each term targets a long-tail keyword and enables rich snippet eligibility.
CREATE TABLE IF NOT EXISTS public.seo_glossary (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    term            text NOT NULL,              -- "BPC-157", "HPLC Purity", "Lyophilisation"
    slug            text NOT NULL UNIQUE,       -- "bpc-157", "hplc-purity"
    definition      text NOT NULL,              -- 2-3 sentence definition
    category        text NOT NULL DEFAULT 'general', -- "peptide" | "technique" | "equipment" | "general"
    related_products text[] DEFAULT '{}',       -- array of product slugs
    related_terms   text[] DEFAULT '{}',        -- array of glossary slugs
    is_published    boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Index for category filtering and publish status
CREATE INDEX IF NOT EXISTS idx_seo_glossary_category ON public.seo_glossary (category) WHERE is_published = true;
CREATE INDEX IF NOT EXISTS idx_seo_glossary_slug ON public.seo_glossary (slug);
