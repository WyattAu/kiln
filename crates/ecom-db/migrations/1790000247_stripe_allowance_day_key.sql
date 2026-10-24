-- The allowance day-key constraint (RESEARCH_LOOP cycle 11 iteration 3).
--
-- The per-user daily aggregate cap (FRAUD-POSTURE.md Tier 1 item 3) was
-- enforced until now by a count-then-insert sequence in the admission
-- site. That is a check-then-act race: two concurrent admissions for
-- one email both read the same count, both pass, and both insert. The
-- count query's doc comment claimed otherwise; the claim was wrong.
--
-- This migration makes the invariant hold at the schema layer, the same
-- way invoice numbers are made unrepresentable: a BEFORE trigger
-- derives a day key (order email + UTC day) for every allowance-marked
-- row, and a UNIQUE partial index refuses a second row with the same
-- key. Concurrent inserts are serialized by the index itself, so the
-- second commit fails with 23505 no matter how the admissions
-- interleave.
--
-- Policy note: the index hard-codes "at most ONE allowance-marked row
-- per email per UTC day", which is the cap value FRAUD-POSTURE.md
-- recommends (1, matching ACP's one_time reason). Raising that cap is
-- a deliberate migration, not a constant flip: the schema encodes the
-- policy, and the review surface sees the change.
--
-- The admission site's count query stays as a fast-path pre-check (it
-- produces a readable refusal without a Stripe round-trip), but it is
-- no longer the enforcement.

ALTER TABLE public.stripe_payments
    ADD COLUMN IF NOT EXISTS allowance_day_key text;

CREATE OR REPLACE FUNCTION public.stripe_allowance_day_key() RETURNS trigger AS $$
BEGIN
    IF NEW.allowance_session_id IS NOT NULL THEN
        NEW.allowance_day_key := (
            SELECT o.email || '|' || to_char(
                NEW.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD')
            FROM public.orders o WHERE o.id = NEW.order_id
        );
    ELSE
        NEW.allowance_day_key := NULL;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS stripe_allowance_day_key ON public.stripe_payments;
CREATE TRIGGER stripe_allowance_day_key
    BEFORE INSERT OR UPDATE OF allowance_session_id, order_id, created_at
    ON public.stripe_payments
    FOR EACH ROW EXECUTE FUNCTION public.stripe_allowance_day_key();

CREATE UNIQUE INDEX IF NOT EXISTS uq_stripe_payments_allowance_day
    ON public.stripe_payments (allowance_day_key)
    WHERE allowance_day_key IS NOT NULL;
