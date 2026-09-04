use rust_decimal::Decimal;
use sqlx::postgres::PgPool;

/// Repository for analytics database operations (complex queries with JOINs, aggregations, materialized views).
#[derive(Clone)]
pub struct AnalyticsRepo {
    pool: PgPool,
}

/// SQL fragment excluding internal/test orders by email domain. Appended to a
/// `WHERE` clause of a query over `orders` (the column is unambiguous while
/// `orders` is the only table exposing `email`). Mirrors the exclusion used by
/// `OrderRepo`/`PaymentRepo` so admin KPIs stay consistent with admin listings.
const TEST_EXCLUDE_FRAGMENT: &str = " AND email NOT ILIKE '%@kingstonpeptides.com' AND email NOT ILIKE '%@test.com' AND email NOT ILIKE '%@t.local'";

/// Canonical **realized-revenue** basis for all revenue KPIs.
///
/// The order statuses whose `total` counts toward revenue. Everything else
/// (`pending_payment`, `cancelled`, `refunded`) is excluded — the old
/// `NOT IN ('cancelled','refunded')` basis inflated headline revenue with
/// unpaid and abandoned checkouts. Date basis is always `created_at`.
///
/// Every revenue/SUM query in the workspace must use this fragment so the
/// dashboard, ticker, and charts cannot disagree.
pub const PAID_STATUSES_SQL: &str = "('paid', 'processing', 'under_review', \
     'ready_for_collection', 'shipped', 'delivered', 'collected')";

impl AnalyticsRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Refresh the `mv_revenue_daily` materialized view.
    pub async fn refresh_revenue_daily(&self) -> Result<(), sqlx::Error> {
        sqlx::query("REFRESH MATERIALIZED VIEW CONCURRENTLY mv_revenue_daily")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Refresh the `mv_sales_velocity` materialized view.
    /// Uses non-concurrent refresh to avoid unique-index dependency.
    pub async fn refresh_sales_velocity(&self) -> Result<(), sqlx::Error> {
        sqlx::query("REFRESH MATERIALIZED VIEW mv_sales_velocity")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Refresh the `mv_top_products` materialized view.
    pub async fn refresh_top_products(&self) -> Result<(), sqlx::Error> {
        sqlx::query("REFRESH MATERIALIZED VIEW CONCURRENTLY mv_top_products")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Fetch daily revenue data from `mv_revenue_daily`.
    pub async fn daily_revenue(
        &self,
        limit: i64,
    ) -> Result<Vec<(chrono::NaiveDate, i64, Decimal, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (chrono::NaiveDate, i64, Decimal, Decimal)>(
            "SELECT date, order_count, revenue, avg_order_value FROM mv_revenue_daily ORDER BY date DESC LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Product performance: JOIN between `order_items` and `orders` with aggregations.
    pub async fn product_performance(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, i64, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (String, Option<String>, i64, i64, Decimal)>(
            "SELECT
                oi.product_name,
                oi.variant_name,
                SUM(oi.quantity) as total_purchased,
                COUNT(DISTINCT oi.order_id) as order_count,
                SUM(oi.quantity * oi.price) as total_revenue
            FROM order_items oi
            JOIN orders o ON o.id = oi.order_id
            WHERE o.status NOT IN ('cancelled', 'refunded')
              AND o.created_at > NOW() - INTERVAL '30 days'
            GROUP BY oi.product_name, oi.variant_name
            ORDER BY total_purchased DESC
            LIMIT 20",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Conversion funnel: counts across `page_views` and `orders` tables.
    pub async fn conversion_funnel(&self) -> Result<(i64, i64, i64, i64), sqlx::Error> {
        let (viewed, added_to_cart, checkout, completed) = tokio::join!(
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT session_id) FROM page_views WHERE page_type = 'product' AND created_at > NOW() - INTERVAL '30 days'",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT session_id) FROM page_views WHERE page_type = 'cart' AND created_at > NOW() - INTERVAL '30 days'",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM orders WHERE created_at > NOW() - INTERVAL '30 days'",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM orders WHERE status IN ('paid', 'shipped', 'delivered') AND created_at > NOW() - INTERVAL '30 days'",
            )
            .fetch_one(&self.pool),
        );

        Ok((
            viewed.unwrap_or((0i64,)).0,
            added_to_cart.unwrap_or((0i64,)).0,
            checkout.unwrap_or((0i64,)).0,
            completed.unwrap_or((0i64,)).0,
        ))
    }

    /// Customer metrics: total customers, repeat customers, avg order value, total revenue.
    pub async fn customer_metrics(
        &self,
    ) -> Result<(i64, i64, Option<Decimal>, Option<Decimal>), sqlx::Error> {
        let (total_customers, repeat_customers, avg_order_value, total_revenue) = tokio::join!(
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT email) FROM orders WHERE status NOT IN ('cancelled', 'refunded')",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM (SELECT email FROM orders WHERE status NOT IN ('cancelled', 'refunded') GROUP BY email HAVING COUNT(*) > 1) sub",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (Option<Decimal>,)>(
                "SELECT AVG(total) FROM orders WHERE status NOT IN ('cancelled', 'refunded')",
            )
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (Option<Decimal>,)>(
                "SELECT SUM(total) FROM orders WHERE status NOT IN ('cancelled', 'refunded')",
            )
            .fetch_one(&self.pool),
        );

        Ok((
            total_customers?.0,
            repeat_customers?.0,
            avg_order_value?.0,
            total_revenue?.0,
        ))
    }

    /// Recent orders (last 30 minutes) and active user count.
    pub async fn realtime_data(
        &self,
    ) -> Result<
        (
            Vec<(
                String,
                String,
                String,
                Decimal,
                chrono::DateTime<chrono::Utc>,
            )>,
            i64,
        ),
        sqlx::Error,
    > {
        let (recent_orders, active_users) = tokio::join!(
            sqlx::query_as::<
                _,
                (
                    String,
                    String,
                    String,
                    Decimal,
                    chrono::DateTime<chrono::Utc>,
                ),
            >(
                "SELECT order_number, email, status::text, total, created_at
                FROM orders
                WHERE created_at > NOW() - INTERVAL '30 minutes'
                ORDER BY created_at DESC
                LIMIT 10",
            )
            .fetch_all(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT session_id) FROM page_views WHERE created_at > NOW() - INTERVAL '30 minutes'",
            )
            .fetch_one(&self.pool),
        );

        Ok((recent_orders?, active_users.unwrap_or((0i64,)).0))
    }

    /// Forecast data from `mv_sales_velocity`.
    pub async fn forecast_data(
        &self,
    ) -> Result<Vec<(String, String, String, Decimal, i64, Option<Decimal>)>, sqlx::Error> {
        sqlx::query_as::<_, (String, String, String, Decimal, i64, Option<Decimal>)>(
            "SELECT product_name, variant_name, product_variant_id::text,
                daily_velocity, current_stock, days_until_stockout
             FROM mv_sales_velocity
             ORDER BY days_until_stockout ASC NULLS LAST",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Top products from `mv_top_products`.
    pub async fn top_products(
        &self,
    ) -> Result<Vec<(String, Option<String>, i64, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (String, Option<String>, i64, Decimal)>(
            "SELECT product_name, variant_name, total_sold, total_revenue FROM mv_top_products LIMIT 20",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Orders grouped by status. `exclude_test` omits internal/test orders.
    pub async fn orders_by_status(
        &self,
        exclude_test: bool,
    ) -> Result<Vec<(String, i64)>, sqlx::Error> {
        let test = if exclude_test {
            TEST_EXCLUDE_FRAGMENT
        } else {
            ""
        };
        let sql = format!(
            "SELECT status::text, COUNT(*) FROM orders WHERE 1=1{test} GROUP BY status ORDER BY count DESC"
        );
        sqlx::query_as::<_, (String, i64)>(&sql)
            .fetch_all(&self.pool)
            .await
    }

    /// Current month order status breakdown (for chart data). `exclude_test`
    /// omits internal/test orders.
    pub async fn current_month_status_breakdown(
        &self,
        exclude_test: bool,
    ) -> Result<Vec<(String, i64)>, sqlx::Error> {
        let test = if exclude_test {
            TEST_EXCLUDE_FRAGMENT
        } else {
            ""
        };
        let sql = format!(
            "SELECT status::text, COUNT(*) FROM orders \
             WHERE date_trunc('month', created_at) = date_trunc('month', NOW()){test} \
             GROUP BY status ORDER BY count DESC"
        );
        sqlx::query_as::<_, (String, i64)>(&sql)
            .fetch_all(&self.pool)
            .await
    }

    /// Get real-time dashboard metrics: active carts, pending payments, orders today.
    ///
    /// `exclude_test` omits internal/test orders (email-domain based) from
    /// every metric — active carts use `pending_payment` (the `order_status`
    /// enum has no `'pending'` value; the old literal errored and the metric
    /// was silently swallowed to 0).
    pub async fn get_realtime_metrics(
        &self,
        exclude_test: bool,
    ) -> Result<(i64, i64, i64, Decimal), sqlx::Error> {
        let test = if exclude_test {
            TEST_EXCLUDE_FRAGMENT
        } else {
            ""
        };
        let payment_test = if exclude_test {
            " AND o.email NOT ILIKE '%@kingstonpeptides.com' AND o.email NOT ILIKE '%@test.com' AND o.email NOT ILIKE '%@t.local'"
        } else {
            ""
        };
        let active_carts_sql = format!(
            "SELECT COUNT(*) FROM orders WHERE status = 'pending_payment' AND created_at > NOW() - INTERVAL '1 hour'{test}"
        );
        let pending_payments_sql = format!(
            "SELECT COUNT(*) FROM payments p LEFT JOIN orders o ON o.id = p.order_id WHERE p.status = 'pending'{payment_test}"
        );
        let orders_today_sql =
            format!("SELECT COUNT(*) FROM orders WHERE DATE(created_at) = CURRENT_DATE{test}");
        let revenue_today_sql = format!(
            "SELECT COALESCE(SUM(total), 0) FROM orders WHERE DATE(created_at) = CURRENT_DATE AND status IN {PAID_STATUSES_SQL}{test}"
        );
        let (active_carts, pending_payments, orders_today, revenue_today) = tokio::join!(
            sqlx::query_as::<_, (i64,)>(&active_carts_sql).fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(&pending_payments_sql).fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(&orders_today_sql).fetch_one(&self.pool),
            sqlx::query_as::<_, (Decimal,)>(&revenue_today_sql).fetch_one(&self.pool),
        );

        Ok((
            active_carts.unwrap_or((0i64,)).0,
            pending_payments.unwrap_or((0i64,)).0,
            orders_today.unwrap_or((0i64,)).0,
            revenue_today.unwrap_or((Decimal::ZERO,)).0,
        ))
    }

    /// Get revenue chart data for a given period (daily, weekly, monthly).
    pub async fn get_revenue_chart_data(
        &self,
        period: &str,
    ) -> Result<Vec<(String, Decimal, i64, Decimal)>, sqlx::Error> {
        let (trunc, interval) = match period {
            "weekly" => ("week", "90 days"),
            "monthly" => ("month", "365 days"),
            _ => ("day", "30 days"),
        };

        let query = format!(
            "SELECT
               DATE_TRUNC('{trunc}', created_at)::date::text AS period,
               SUM(total) AS revenue,
               COUNT(*) AS order_count,
               AVG(total) AS avg_order_value
             FROM orders
             WHERE status IN {PAID_STATUSES_SQL}
               AND created_at > NOW() - INTERVAL '{interval}'
             GROUP BY period
             ORDER BY period ASC"
        );

        sqlx::query_as::<_, (String, Decimal, i64, Decimal)>(&query)
            .fetch_all(&self.pool)
            .await
    }

    /// Get enhanced conversion funnel with time range filtering.
    pub async fn get_conversion_funnel_enhanced(
        &self,
        days: i32,
    ) -> Result<(i64, i64, i64, i64, f64), sqlx::Error> {
        let interval = format!("{days} days");

        let (viewed, added_to_cart, checkout, completed) = tokio::join!(
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT session_id) FROM page_views WHERE page_type = 'product' AND created_at > NOW() - $1::interval",
            )
            .bind(&interval)
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(DISTINCT session_id) FROM page_views WHERE page_type = 'cart' AND created_at > NOW() - $1::interval",
            )
            .bind(&interval)
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM orders WHERE created_at > NOW() - $1::interval",
            )
            .bind(&interval)
            .fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM orders WHERE status IN ('paid', 'shipped', 'delivered') AND created_at > NOW() - $1::interval",
            )
            .bind(&interval)
            .fetch_one(&self.pool),
        );

        let viewed = viewed.unwrap_or((0i64,)).0;
        let added_to_cart = added_to_cart.unwrap_or((0i64,)).0;
        let checkout = checkout.unwrap_or((0i64,)).0;
        let completed = completed.unwrap_or((0i64,)).0;

        let conversion_rate = if viewed > 0 {
            #[allow(clippy::cast_precision_loss)]
            {
                (completed as f64 / viewed as f64) * 100.0
            }
        } else {
            0.0
        };

        Ok((viewed, added_to_cart, checkout, completed, conversion_rate))
    }

    /// Refresh all materialized views at once using the database function.
    pub async fn refresh_materialized_views(&self) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT refresh_analytics_views()")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Generate a simple moving average forecast for a product variant.
    pub async fn generate_forecast(
        &self,
        product_variant_id: uuid::Uuid,
        days_ahead: i32,
    ) -> Result<Vec<(chrono::NaiveDate, Decimal, Decimal, Decimal)>, sqlx::Error> {
        // Compute 30-day moving average daily demand
        let row: (Decimal,) = sqlx::query_as(&format!(
            "SELECT COALESCE(SUM(quantity), 0)::numeric / 30.0
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE oi.product_variant_id = $1
               AND o.created_at > NOW() - INTERVAL '30 days'
               AND o.status IN {PAID_STATUSES_SQL}"
        ))
        .bind(product_variant_id)
        .fetch_one(&self.pool)
        .await?;

        let daily_demand = row.0;
        // Standard deviation approximation: use 20% of mean as confidence band
        let std_dev = daily_demand * Decimal::new(2, 1);

        #[allow(clippy::cast_sign_loss)]
        let mut forecasts = Vec::with_capacity(days_ahead as usize);
        for i in 1..=days_ahead {
            let date = chrono::Utc::now().date_naive() + chrono::Duration::days(i64::from(i));
            let predicted = daily_demand * Decimal::from(i);
            let ci_low = (predicted - std_dev * Decimal::from(i)).max(Decimal::ZERO);
            let ci_high = predicted + std_dev * Decimal::from(i);
            forecasts.push((date, predicted, ci_low, ci_high));
        }
        Ok(forecasts)
    }

    /// Compare past forecasts with actual sales to compute accuracy.
    pub async fn get_forecast_accuracy(
        &self,
        product_variant_id: uuid::Uuid,
    ) -> Result<(Decimal, Decimal), sqlx::Error> {
        // Actual sales in last 30 days
        let actual: (Decimal,) = sqlx::query_as(&format!(
            "SELECT COALESCE(SUM(quantity), 0)::numeric
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE oi.product_variant_id = $1
               AND o.created_at > NOW() - INTERVAL '30 days'
               AND o.status IN {PAID_STATUSES_SQL}"
        ))
        .bind(product_variant_id)
        .fetch_one(&self.pool)
        .await?;

        // Historical average (30-60 days ago) as baseline forecast
        let historical: (Decimal,) = sqlx::query_as(&format!(
            "SELECT COALESCE(SUM(quantity), 0)::numeric
             FROM order_items oi
             JOIN orders o ON o.id = oi.order_id
             WHERE oi.product_variant_id = $1
               AND o.created_at > NOW() - INTERVAL '60 days'
               AND o.created_at <= NOW() - INTERVAL '30 days'
               AND o.status IN {PAID_STATUSES_SQL}"
        ))
        .bind(product_variant_id)
        .fetch_one(&self.pool)
        .await?;

        let actual_val = actual.0;
        let forecast_val = historical.0;

        // Mean absolute percentage error (lower is better)
        let mape = if actual_val > Decimal::ZERO {
            ((actual_val - forecast_val).abs() / actual_val * Decimal::from(100)).round_dp(2)
        } else if forecast_val == Decimal::ZERO {
            Decimal::ZERO
        } else {
            Decimal::new(100, 0)
        };

        Ok((actual_val, mape))
    }

    /// Get products that will run out of stock within 7 days based on sales velocity.
    pub async fn get_low_stock_forecasts(
        &self,
    ) -> Result<Vec<(uuid::Uuid, String, String, i64, Decimal, Option<Decimal>)>, sqlx::Error> {
        sqlx::query_as::<_, (uuid::Uuid, String, String, i64, Decimal, Option<Decimal>)>(&format!(
            "SELECT
               pv.id AS variant_id,
               p.name AS product_name,
               pv.name AS variant_name,
               pv.stock AS current_stock,
               COALESCE(SUM(oi.quantity), 0)::numeric / 30.0 AS daily_velocity,
               CASE
                 WHEN SUM(oi.quantity) IS NULL OR SUM(oi.quantity) = 0 THEN NULL
                 ELSE pv.stock / (SUM(oi.quantity)::numeric / 30.0)
               END AS days_until_stockout
             FROM product_variants pv
             JOIN products p ON p.id = pv.product_id
              LEFT JOIN order_items oi ON oi.product_variant_id = pv.id
              LEFT JOIN orders o ON o.id = oi.order_id
                AND o.created_at > NOW() - INTERVAL '30 days'
                AND o.status IN {PAID_STATUSES_SQL}
             WHERE pv.is_active = true
               AND pv.stock > 0
             GROUP BY pv.id, p.name, pv.name, pv.stock
             HAVING
               CASE
                 WHEN SUM(oi.quantity) IS NULL OR SUM(oi.quantity) = 0 THEN NULL
                 ELSE pv.stock / (SUM(oi.quantity)::numeric / 30.0)
               END IS NOT NULL
               AND CASE
                 WHEN SUM(oi.quantity) IS NULL OR SUM(oi.quantity) = 0 THEN NULL
                 ELSE pv.stock / (SUM(oi.quantity)::numeric / 30.0)
               END <= 7
             ORDER BY days_until_stockout ASC",
        ))
        .fetch_all(&self.pool)
        .await
    }

    /// Summary aggregates: total orders, revenue, active products, pending payments.
    ///
    /// `exclude_test` omits internal/test orders (email-domain based) so
    /// dashboard KPIs match what the admin listings show after "HIDE TEST".
    pub async fn summary(
        &self,
        exclude_test: bool,
        vendor_id: Option<uuid::Uuid>,
    ) -> Result<(i64, Decimal, i64, i64), sqlx::Error> {
        let test = if exclude_test {
            TEST_EXCLUDE_FRAGMENT
        } else {
            ""
        };
        let payment_test = if exclude_test {
            " AND o.email NOT ILIKE '%@kingstonpeptides.com' AND o.email NOT ILIKE '%@test.com' AND o.email NOT ILIKE '%@t.local'"
        } else {
            ""
        };
        // Vendor scoping: marketplace staff see their restaurant only.
        let (vendor_orders, vendor_payment) = match vendor_id {
            Some(_) => (" AND vendor_id = $1", " AND o.vendor_id = $1"),
            None => ("", ""),
        };
        let total_orders_sql =
            format!("SELECT COUNT(*) FROM orders WHERE 1=1{test}{vendor_orders}");
        let total_revenue_sql = format!(
            "SELECT COALESCE(SUM(total), 0) FROM orders WHERE status IN {PAID_STATUSES_SQL}{test}{vendor_orders}"
        );
        let pending_payments_sql = format!(
            "SELECT COUNT(*) FROM payments p LEFT JOIN orders o ON o.id = p.order_id WHERE p.status = 'pending'{payment_test}{vendor_payment}"
        );
        let orders_q = sqlx::query_as::<_, (i64,)>(&total_orders_sql);
        let orders_q = if vendor_id.is_some() {
            orders_q.bind(vendor_id)
        } else {
            orders_q
        };
        let revenue_q = sqlx::query_as::<_, (Decimal,)>(&total_revenue_sql);
        let revenue_q = if vendor_id.is_some() {
            revenue_q.bind(vendor_id)
        } else {
            revenue_q
        };
        let pending_q = sqlx::query_as::<_, (i64,)>(&pending_payments_sql);
        let pending_q = if vendor_id.is_some() {
            pending_q.bind(vendor_id)
        } else {
            pending_q
        };
        let (total_orders, total_revenue, total_products, pending_payments) = tokio::join!(
            orders_q.fetch_one(&self.pool),
            revenue_q.fetch_one(&self.pool),
            sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) FROM products WHERE is_active = true AND ($1::uuid IS NULL OR vendor_id = $1)",
            )
            .bind(vendor_id)
            .fetch_one(&self.pool),
            pending_q.fetch_one(&self.pool),
        );

        Ok((
            total_orders?.0,
            total_revenue?.0,
            total_products?.0,
            pending_payments?.0,
        ))
    }
}
