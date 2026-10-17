-- The durable idempotency claim learns the request fingerprint.
--
-- RESEARCH_LOOP cycle 7 iteration 1: the middleware (Redis + in-process
-- memory) compares fingerprints on every replay, but the two layers that
-- survive a restart — this table and the route's DashMap — replayed
-- WITHOUT checking, so the mismatch guarantee died with the process:
-- exactly the restart this table exists to survive. Stripe compares
-- parameters on every replay; the IETF idempotency-key draft (-07)
-- standardizes the "idempotency fingerprint" for the same reason.
--
-- The stored value is a SHA-256 over the typed re-serialization of the
-- order payload (struct field order, client key order erased), computed
-- by the route. Rows written before this column existed carry NULL and
-- replay unchecked — fail-open for legacy claims, documented in the
-- route; the 7-day retention sweep ages them out.
ALTER TABLE public.order_idempotency
    ADD COLUMN IF NOT EXISTS fingerprint TEXT;
