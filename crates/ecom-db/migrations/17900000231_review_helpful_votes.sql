-- Server-side dedupe for review helpful votes. The endpoint is public
-- (anonymous votes are legitimate), so ballots are keyed by authenticated
-- user id or a stable hash of (client ip, user agent) — one vote per key
-- per review. The client-side localStorage damping stays as UX sugar;
-- this table is the authority.
CREATE TABLE IF NOT EXISTS public.product_review_helpful_votes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    review_id uuid NOT NULL REFERENCES public.product_reviews(id) ON DELETE CASCADE,
    voter_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT uq_prhv_review_voter UNIQUE (review_id, voter_key)
);

CREATE INDEX IF NOT EXISTS idx_prhv_review ON public.product_review_helpful_votes (review_id);
