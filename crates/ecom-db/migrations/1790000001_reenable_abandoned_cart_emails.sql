-- Re-enable the abandoned-cart email worker.
--
-- Migration 1753300000 (`disable_reorder_and_abandoned_cart_emails`) forces
-- `feature_overrides('abandoned_cart') = false` with `ON CONFLICT DO UPDATE`,
-- so merely flipping the row in prod would be undone if that migration ever
-- re-applied (fresh DB, rollback + re-apply, test env rebuild). This
-- migration is timestamped AFTER it, so both fresh and existing databases
-- converge on `enabled = true`.
--
-- Reorder reminders stay disabled (the 1753300000 row for
-- `reorder_reminders` is untouched) — the digest fix ships with the worker
-- but the brand decision is to keep that channel off.
--
-- The admin panel toggle (`PUT /api/v1/admin/features/abandoned_cart`)
-- remains the operational hot-flip; this migration only sets the initial
-- runtime state for new environments.
INSERT INTO public.feature_overrides (feature_key, is_enabled, updated_by)
VALUES ('abandoned_cart', true, NULL)
ON CONFLICT (feature_key)
DO UPDATE SET is_enabled = EXCLUDED.is_enabled,
              updated_by  = EXCLUDED.updated_by,
              updated_at  = NOW();
