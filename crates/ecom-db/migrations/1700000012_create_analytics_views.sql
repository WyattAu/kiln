CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_revenue_daily AS
SELECT
  DATE(created_at) AS date,
  COUNT(*) AS order_count,
  SUM(total) AS revenue,
  AVG(total) AS avg_order_value
FROM public.orders
WHERE status NOT IN ('cancelled', 'refunded')
GROUP BY DATE(created_at)
WITH DATA;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_revenue_daily_date ON public.mv_revenue_daily (date);

CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_top_products AS
SELECT
  oi.product_name,
  oi.variant_name,
  SUM(oi.quantity) AS total_sold,
  SUM(oi.quantity * oi.price) AS total_revenue
FROM public.order_items oi
JOIN public.orders o ON o.id = oi.order_id
WHERE o.status NOT IN ('cancelled', 'refunded')
GROUP BY oi.product_name, oi.variant_name
ORDER BY total_sold DESC
WITH DATA;
