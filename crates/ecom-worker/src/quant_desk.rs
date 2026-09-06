//! Quant desk: churn-risk scoring and next-purchase prediction.
//!
//! Nightly worker that computes per-customer:
//! - `churn_risk` (0.0–1.0): probability the customer has lapsed
//! - `next_purchase_days`: expected days until next order (periodicity)
//! - `segment`: champions / loyal / `at_risk` / lost / new
//!
//! Uses order history only (no PII beyond the customer UUID).

use std::time::Duration;

use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Rows per multi-row upsert into `customer_quant_scores`. Bounds the
/// working set and statement size — small enough to stay well under
/// Postgres' parameter limits, large enough to cut round-trips.
const QUANT_DESK_CHUNK: usize = 250;

/// Customer order-history features used by the scoring models.
#[derive(Debug, Clone)]
struct CustomerFeatures {
    user_id: Uuid,
    order_count: i64,
    total_spend: f64,
    days_since_first: i64,
    days_since_last: i64,
    avg_gap_days: f64,
}

/// Nightly quant model worker.
pub struct QuantDeskWorker {
    pool: PgPool,
}

impl QuantDeskWorker {
    #[must_use]
    /// Create the worker with a shared pool handle.
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Run forever (daily cycle).
    pub async fn run(&self) -> anyhow::Result<()> {
        tracing::info!("Quant desk worker started (daily cycle)");
        loop {
            if let Err(e) = self.run_cycle().await {
                tracing::warn!(error = %e, "Quant desk cycle failed");
            }
            tokio::time::sleep(Duration::from_hours(24)).await;
        }
    }

    /// One scoring pass over all customers with order history.
    async fn run_cycle(&self) -> anyhow::Result<()> {
        let features = self.extract_features().await?;
        tracing::info!(customers = features.len(), "Quant desk: scoring customers");

        // Chunked multi-row upsert — the previous per-customer `execute` loop
        // made one round-trip per customer (N+1) and kept the profile Vec
        // alive for the whole pass. Batching bounds the working set and cuts
        // the cycle from N round-trips to N/CHUNK.
        for chunk in features.chunks(QUANT_DESK_CHUNK) {
            // NOTE: `push_values` emits the `VALUES` keyword itself (sqlx 0.8
            // `QueryBuilder::push_values` → `self.push("VALUES ")`), so the
            // seed string must NOT end with one — a trailing one produced
            // `VALUES VALUES` and failed every cycle (silently: the result
            // was discarded below).
            let mut qb = sqlx::QueryBuilder::new(
                r"INSERT INTO customer_quant_scores
                       (user_id, churn_risk, next_purchase_days, segment, scored_at)
                   ",
            );
            qb.push_values(chunk, |mut b, f| {
                let churn_risk = compute_churn_risk(f);
                let next_purchase_days = predict_next_purchase_days(f);
                let segment = classify_segment(f, churn_risk);
                b.push_bind(f.user_id)
                    .push_bind(churn_risk)
                    .push_bind(next_purchase_days)
                    .push_bind(segment)
                    .push("now()");
            });
            qb.push(
                r" ON CONFLICT (user_id) DO UPDATE SET
                     churn_risk = EXCLUDED.churn_risk,
                     next_purchase_days = EXCLUDED.next_purchase_days,
                     segment = EXCLUDED.segment,
                     scored_at = now()",
            );
            // A failed upsert means the whole cycle scored nothing; that
            // must be loud (the discarded result hid the `VALUES VALUES` bug
            // for its whole life).
            if let Err(e) = qb.build().execute(&self.pool).await {
                tracing::warn!(error = %e, "quant desk: customer_quant_scores upsert failed");
            }
        }

        Ok(())
    }

    /// Extract per-customer features from order history.
    async fn extract_features(&self) -> anyhow::Result<Vec<CustomerFeatures>> {
        let rows = sqlx::query_as::<_, (Uuid, i64, f64, i64, i64, f64)>(
            r"SELECT user_id,
                    COUNT(*)::bigint as order_count,
                    COALESCE(SUM(total), 0)::float8 as total_spend,
                    EXTRACT(DAY FROM now() - MIN(created_at))::bigint as days_since_first,
                    EXTRACT(DAY FROM now() - MAX(created_at))::bigint as days_since_last,
                    COALESCE(EXTRACT(DAY FROM MAX(created_at) - MIN(created_at)) / GREATEST(COUNT(*) - 1, 1), 0)::float8 as avg_gap_days
               FROM orders
              WHERE user_id IS NOT NULL
                AND status IN ('paid', 'processing', 'shipped', 'delivered')
              GROUP BY user_id
              HAVING COUNT(*) >= 1",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(
                |(
                    user_id,
                    order_count,
                    total_spend,
                    days_since_first,
                    days_since_last,
                    avg_gap_days,
                )| CustomerFeatures {
                    user_id,
                    order_count,
                    total_spend,
                    days_since_first,
                    days_since_last,
                    avg_gap_days,
                },
            )
            .collect())
    }
}

/// Compute churn risk (0.0 = active, 1.0 = churned).
///
/// Heuristic model:
/// - If the customer has never ordered → 1.0
/// - If `days_since_last` > 3× their average gap → high risk
/// - First-time customers get a "new customer" grace period
fn compute_churn_risk(f: &CustomerFeatures) -> f64 {
    if f.order_count == 0 {
        return 1.0;
    }

    let expected_gap = if f.avg_gap_days > 0.0 {
        f.avg_gap_days
    } else {
        60.0
    };
    #[allow(clippy::cast_precision_loss)] // day-granularity scoring, not money
    let ratio = f.days_since_last as f64 / expected_gap;

    // Base risk grows with the ratio of time-since-last to expected-gap
    let base_risk = if ratio <= 1.0 {
        0.0
    } else if ratio >= 3.0 {
        0.95
    } else {
        (ratio - 1.0) / 2.0 * 0.9
    };

    // New customers (1 order, <90 days) get a discount
    let new_customer_discount = if f.order_count == 1 && f.days_since_first < 90 {
        0.3
    } else {
        0.0
    };

    (base_risk - new_customer_discount).clamp(0.0, 1.0)
}

/// Predict days until next purchase based on order periodicity.
///
/// Returns `None` for first-time customers (no pattern established).
fn predict_next_purchase_days(f: &CustomerFeatures) -> Option<i64> {
    if f.order_count < 2 {
        return None;
    }
    let expected = f.avg_gap_days;
    if expected <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // day-granularity estimate
    let remaining = expected - f.days_since_last as f64;
    #[allow(clippy::cast_possible_truncation)] // floor to whole days
    Some(remaining.max(0.0) as i64)
}

/// Classify customer into a segment for the segment builder.
fn classify_segment(f: &CustomerFeatures, churn_risk: f64) -> String {
    if f.order_count >= 5 && f.total_spend > 500.0 && churn_risk < 0.3 {
        "champion".to_string()
    } else if churn_risk > 0.7 {
        if f.total_spend > 200.0 {
            "cant_lose".to_string()
        } else {
            "lost".to_string()
        }
    } else if f.order_count == 1 {
        "new".to_string()
    } else if churn_risk > 0.4 {
        "at_risk".to_string()
    } else {
        "loyal".to_string()
    }
}
