-- Materialized view for daily revenue metrics
CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_daily_revenue AS
SELECT
  DATE(created_at) AS date,
  COUNT(*) AS order_count,
  SUM(total) AS revenue,
  AVG(total) AS avg_order_value,
  COUNT(*) FILTER (WHERE status = 'paid') AS paid_orders,
  SUM(total) FILTER (WHERE status = 'paid') AS paid_revenue
FROM public.orders
WHERE status NOT IN ('cancelled', 'refunded')
GROUP BY DATE(created_at)
WITH DATA;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_daily_revenue_date
  ON public.mv_daily_revenue (date);

-- Materialized view for product-level performance metrics
CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_product_performance AS
SELECT
  oi.product_variant_id,
  oi.product_name,
  oi.variant_name,
  SUM(oi.quantity) AS total_quantity_sold,
  COUNT(DISTINCT oi.order_id) AS order_count,
  SUM(oi.quantity * oi.price) AS total_revenue,
  AVG(oi.price) AS avg_unit_price,
  COUNT(DISTINCT DATE(o.created_at)) AS active_days,
  MIN(o.created_at) AS first_sale,
  MAX(o.created_at) AS last_sale
FROM public.order_items oi
JOIN public.orders o ON o.id = oi.order_id
WHERE o.status NOT IN ('cancelled', 'refunded')
GROUP BY oi.product_variant_id, oi.product_name, oi.variant_name
WITH DATA;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_product_performance_variant
  ON public.mv_product_performance (product_variant_id);

-- Materialized view for customer cohort / retention data
CREATE MATERIALIZED VIEW IF NOT EXISTS public.mv_customer_cohorts AS
WITH first_orders AS (
  SELECT
    email,
    MIN(DATE(created_at)) AS cohort_date
  FROM public.orders
  WHERE status NOT IN ('cancelled', 'refunded')
  GROUP BY email
),
order_periods AS (
  SELECT
    fo.email,
    fo.cohort_date,
    DATE(o.created_at) AS order_date,
    -- DATE - DATE in Postgres already yields integer days; wrapping it in
    -- EXTRACT(DAY FROM <integer>) is invalid (extract expects an interval)
    -- and aborted the whole migration chain on fresh databases.
    (DATE(o.created_at) - fo.cohort_date)::int AS days_since_first
  FROM public.orders o
  JOIN first_orders fo ON fo.email = o.email
  WHERE o.status NOT IN ('cancelled', 'refunded')
)
SELECT
  cohort_date,
  COUNT(DISTINCT email) AS cohort_size,
  COUNT(DISTINCT CASE WHEN days_since_first >= 0 THEN email END) AS retained_0d,
  COUNT(DISTINCT CASE WHEN days_since_first >= 30 THEN email END) AS retained_30d,
  COUNT(DISTINCT CASE WHEN days_since_first >= 90 THEN email END) AS retained_90d,
  COUNT(DISTINCT CASE WHEN days_since_first >= 180 THEN email END) AS retained_180d,
  COUNT(DISTINCT CASE WHEN days_since_first >= 365 THEN email END) AS retained_365d
FROM order_periods
GROUP BY cohort_date
WITH DATA;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_customer_cohorts_date
  ON public.mv_customer_cohorts (cohort_date);

-- Refresh function for all analytics materialized views
CREATE OR REPLACE FUNCTION public.refresh_analytics_views()
RETURNS void
LANGUAGE plpgsql
AS $$
BEGIN
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_revenue_daily;
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_top_products;
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_sales_velocity;
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_daily_revenue;
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_product_performance;
  REFRESH MATERIALIZED VIEW CONCURRENTLY public.mv_customer_cohorts;
END;
$$;
