-- Product-level purity and third-party verification.
-- Purity is independent of vial size; content remains on each tested batch.
ALTER TABLE products
    ADD COLUMN IF NOT EXISTS assay_constituents JSONB NOT NULL DEFAULT '[]'::jsonb;

-- The backfill below reads batches.constituents; create it here so fresh
-- databases have it (boot patches cover long-lived databases).
ALTER TABLE batches
    ADD COLUMN IF NOT EXISTS constituents JSONB DEFAULT '[]'::jsonb;

-- Preserve the historical batch data before removing its product-level fields.
-- For each analyte, the newest recorded value becomes the product assay row.
UPDATE products p
SET assay_constituents = assays.rows
FROM (
    SELECT p2.id,
           jsonb_agg(
               jsonb_build_object(
                   'name', latest.name,
                   'purity_percent', latest.purity_percent,
                   'verified_by_janoshik', latest.verified_by_janoshik,
                   'janoshik_test_id', latest.janoshik_test_id
               ) ORDER BY latest.name
           ) AS rows
    FROM products p2
    JOIN (
        SELECT pv.product_id,
               x.name,
               x.purity_percent,
               x.verified_by_janoshik,
               x.janoshik_test_id,
               row_number() OVER (
                   PARTITION BY pv.product_id, lower(trim(x.name))
                   ORDER BY b.created_at DESC, b.id DESC
               ) AS rank
        FROM product_variants pv
        JOIN batches b ON b.product_variant_id = pv.id
        CROSS JOIN LATERAL jsonb_to_recordset(
            CASE WHEN jsonb_typeof(b.constituents) = 'array' THEN b.constituents ELSE '[]'::jsonb END
        ) AS x(
            name text,
            purity_percent text,
            content_mg text,
            unit text,
            verified_by_janoshik boolean,
            janoshik_test_id text
        )
        WHERE NULLIF(trim(x.name), '') IS NOT NULL
    ) latest ON latest.product_id = p2.id AND latest.rank = 1
    GROUP BY p2.id
) assays
WHERE p.id = assays.id;

-- Product assay is the canonical owner of these fields. Keep constituent name,
-- content and unit for existing content displays and variant-specific amounts.
UPDATE batches
SET constituents = COALESCE(
    (
        SELECT jsonb_agg(
            jsonb_build_object(
                'name', x.name,
                'content_mg', x.content_mg,
                'unit', x.unit
            ) ORDER BY x.name
        )
        FROM jsonb_to_recordset(
            CASE WHEN jsonb_typeof(batches.constituents) = 'array' THEN batches.constituents ELSE '[]'::jsonb END
        ) AS x(
            name text,
            purity_percent text,
            content_mg text,
            unit text,
            verified_by_janoshik boolean,
            janoshik_test_id text
        )
        WHERE NULLIF(trim(x.name), '') IS NOT NULL
    ),
    '[]'::jsonb
);
