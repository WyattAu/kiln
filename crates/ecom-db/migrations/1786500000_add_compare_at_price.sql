-- Compare-at ("was") price for sale display.
--
-- product_variants.compare_at_price is the admin-editable source of truth.
-- products.compare_at_price is a DERIVED MIRROR of the lowest-mass active
-- variant's compare_at_price, recomputed by `recalculate_display_fields`
-- on every variant create/update/delete/toggle (same pattern as display_price).
-- The mirror must never be edited directly.

ALTER TABLE product_variants ADD COLUMN IF NOT EXISTS compare_at_price NUMERIC;
ALTER TABLE products        ADD COLUMN IF NOT EXISTS compare_at_price NUMERIC;

COMMENT ON COLUMN product_variants.compare_at_price IS
  'Original ("was") price shown struck-through when on sale; NULL = not on sale. Admin-editable.';
COMMENT ON COLUMN products.compare_at_price IS
  'Derived mirror of the lowest-mass active variant''s compare_at_price (recalculated on variant changes). Do not edit directly.';
