-- Seed three active batches so the Wave 4 /full endpoint payload contains
-- VariantWithBatches[] entries (batches table) for the top products. Without
-- these, the LEFT JOIN on `LEFT JOIN batches b ON ... AND b.status = 'active'`
-- in GET /api/v1/products/{slug}/full yields an empty array per variant and
-- the publicly rendered "Available Batches" table block is hidden via
-- `<Show when={variants.flatMap((vb) => vb.batches).length > 0}>`.
--
-- Resolves the auto-generated product_variant.id via SKU lookup (the variant
-- seed migration 1700000014 uses '<slug>-<mass>mg' as SKU for the 5mg row,
-- which we treat as the canonical batch anchor below).
--
-- Idempotent via ON CONFLICT (batch_number) DO NOTHING -- safe to re-run
-- against an already-seeded dev DB.

DO $$
DECLARE
    variant_id uuid;
BEGIN
    -- 1. BPC-157 — 5mg variant, batch BPC-2025-A01
    SELECT id INTO variant_id
        FROM public.product_variants
        WHERE sku = 'bpc-157-5mg'
        LIMIT 1;
    IF variant_id IS NOT NULL THEN
        INSERT INTO public.batches (
            batch_number, product_variant_id, quantity, remaining_quantity,
            cost_price, manufacturing_date, expiry_date, status
        ) VALUES (
            'BPC-2025-A01', variant_id, 500, 500,
            12.50, '2025-01-15', '2027-01-15', 'active'
        ) ON CONFLICT (batch_number) DO NOTHING;
    END IF;

    -- 2. TB-500 — 5mg variant, batch TB5-2025-A01
    SELECT id INTO variant_id
        FROM public.product_variants
        WHERE sku = 'tb-500-5mg'
        LIMIT 1;
    IF variant_id IS NOT NULL THEN
        INSERT INTO public.batches (
            batch_number, product_variant_id, quantity, remaining_quantity,
            cost_price, manufacturing_date, expiry_date, status
        ) VALUES (
            'TB5-2025-A01', variant_id, 400, 400,
            18.00, '2025-02-01', '2027-02-01', 'active'
        ) ON CONFLICT (batch_number) DO NOTHING;
    END IF;

    -- 3. CJC-1295 — 5mg variant, batch CJC-2025-A01
    SELECT id INTO variant_id
        FROM public.product_variants
        WHERE sku = 'cjc-1295-5mg'
        LIMIT 1;
    IF variant_id IS NOT NULL THEN
        INSERT INTO public.batches (
            batch_number, product_variant_id, quantity, remaining_quantity,
            cost_price, manufacturing_date, expiry_date, status
        ) VALUES (
            'CJC-2025-A01', variant_id, 350, 350,
            15.00, '2025-02-15', '2027-02-15', 'active'
        ) ON CONFLICT (batch_number) DO NOTHING;
    END IF;
END $$;
