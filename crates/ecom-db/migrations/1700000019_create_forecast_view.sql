CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_sales_velocity AS
SELECT
  oi.product_variant_id,
  p.name AS product_name,
  pv.name AS variant_name,
  COALESCE(SUM(oi.quantity), 0)::numeric / 30.0 AS daily_velocity,
  pv.stock AS current_stock,
  CASE
    WHEN SUM(oi.quantity) = 0 OR SUM(oi.quantity) IS NULL THEN NULL
    ELSE pv.stock / (SUM(oi.quantity)::numeric / 30.0)
  END AS days_until_stockout
FROM product_variants pv
JOIN products p ON p.id = pv.product_id
LEFT JOIN order_items oi ON oi.product_variant_id = pv.id
LEFT JOIN orders o ON o.id = oi.order_id
  AND o.created_at > NOW() - INTERVAL '30 days'
  AND o.status NOT IN ('cancelled', 'refunded')
WHERE pv.is_active = true
GROUP BY oi.product_variant_id, p.name, pv.name, pv.stock;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_sales_velocity_variant
  ON public.mv_sales_velocity (product_variant_id);
