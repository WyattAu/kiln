-- Disable the "Time to reorder" + abandoned-cart transactional email
-- workers, in response to the brand's request to stop sending these
-- categories to customers.
--
-- Both keys already exist in FEATURE_CATALOG (see
-- `crates/ecom-core/src/brand_config.rs`) and the admin panel can still
-- re-enable either via `PUT /api/v1/admin/features/{key}`; this migration
-- only sets the *initial* runtime override that the worker cycle check
-- (`is_cycle_enabled` in `AbandonedCartWorker` / `ReorderReminderWorker`)
-- reads at the start of every cycle.
--
-- ON CONFLICT DO UPDATE so re-applying this migration re-asserts the
-- disabled state even if an admin manually flipped the toggle beforehand.
INSERT INTO public.feature_overrides (feature_key, is_enabled, updated_by)
VALUES
    ('abandoned_cart',    false, NULL),
    ('reorder_reminders', false, NULL)
ON CONFLICT (feature_key)
DO UPDATE SET is_enabled = EXCLUDED.is_enabled,
              updated_by  = EXCLUDED.updated_by,
              updated_at  = NOW();
