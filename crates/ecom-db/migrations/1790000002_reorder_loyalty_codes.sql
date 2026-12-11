-- One loyalty promo code per customer for reorder digest emails.
--
-- The row is inserted only AFTER a digest email sends successfully, so a
-- failed send leaves no trace and retries cleanly next cycle. The cooldown
-- gate in `find_reorder_candidates` blocks a new digest while an unexpired
-- code exists for the email (promo validity lives on `promo_codes.valid_until`),
-- guaranteeing at most one reorder email per customer per promo window.
CREATE TABLE IF NOT EXISTS public.reorder_loyalty_codes (
    email text PRIMARY KEY,
    promo_code_id uuid NOT NULL REFERENCES public.promo_codes(id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now()
);
