-- The allowance-funding marker (RESEARCH_LOOP cycle 10 iteration 3).
--
-- FRAUD-POSTURE.md Tier 1 item 3: the per-user daily aggregate cap,
-- "a new column + a query", the only new enforcement point in Tier 1.
--
-- The threat (FRAUD-POSTURE.md line 20): many agents, each within its
-- own one-time allowance, aggregate exposure grows on one customer.
-- The ACP one_time bound scopes each allowance to a single checkout,
-- so the aggregate needs a second identity that survives across
-- checkout sessions. This engine's checkout is email-based
-- (`orders.email`, migration 1700000004: the orders table has no
-- user_id), so the aggregate identity is the order email: the only
-- stable cross-session customer identity the engine has. A users-table
-- join is deliberately not used; agent checkouts need not hold
-- accounts.
--
-- The marker is set by the (future) admission site when a payment is
-- funded by an ACP allowance payload, carrying the allowance's
-- `checkout_session_id` (the ACP bound the PSP honours; see
-- `ecom-core::allowance`). NULL means the payment was not
-- allowance-funded: the cap ignores it.
ALTER TABLE public.stripe_payments
    ADD COLUMN IF NOT EXISTS allowance_session_id text;

-- Serves the daily count query in `stripe_repo::
-- count_allowance_payments_for_email_today` (stripe_payments JOIN
-- orders, date filter, marker filter). Partial: allowance-funded
-- payments are the rare case, so the index stays tiny.
CREATE INDEX IF NOT EXISTS idx_stripe_payments_allowance
    ON public.stripe_payments (created_at)
    WHERE allowance_session_id IS NOT NULL;
