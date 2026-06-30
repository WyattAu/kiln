CREATE TABLE IF NOT EXISTS public.blog_posts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT UNIQUE NOT NULL,
    title TEXT NOT NULL,
    excerpt TEXT,
    body_md TEXT NOT NULL,
    body_html TEXT NOT NULL,
    author_id UUID REFERENCES public.users(id),
    tags TEXT[] DEFAULT '{}',
    cover_image_url TEXT,
    og_image_url TEXT,
    meta_description TEXT,
    canonical_url TEXT,
    robots_index BOOLEAN DEFAULT TRUE,
    status TEXT NOT NULL DEFAULT 'draft',
    published_at TIMESTAMPTZ,
    scheduled_for TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS blog_posts_published_idx ON public.blog_posts (published_at DESC)
    WHERE status = 'published';

CREATE INDEX IF NOT EXISTS blog_posts_slug_idx ON public.blog_posts (slug);

CREATE INDEX IF NOT EXISTS blog_posts_tags_idx ON public.blog_posts USING GIN (tags);
