//! Internal rollup surface (tenant-billing design KC-3).
//!
//! The control plane pulls each tenant storefront's cleared monthly
//! totals through this endpoint, authenticated with the tenant's API
//! key (`rollup:read` scope). Integrity model: TLS + API-key
//! authentication, plus a content hash the control plane stores as
//! evidence of exactly what it received (the kernel stores only key
//! hashes, so payload signing with key material is impossible by
//! design; see docs/tenant-billing-design.md §4).

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::middleware::auth::ApiKeyAuth;
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;

#[must_use]
pub fn parse_month(month: &str) -> Option<(i32, u32)> {
    let (y, m) = month.split_once('-')?;
    let year: i32 = y.parse().ok()?;
    let mon: u32 = m.parse().ok()?;
    // Sane-range check: "26-01" must not silently become year 26 on a
    // financial rollup (fail closed on ambiguous input).
    if !(2000..=2100).contains(&year) || !(1..=12).contains(&mon) {
        return None;
    }
    Some((year, mon))
}

#[must_use]
pub fn canonical(month: &str, total: &str, count: i64) -> String {
    format!("rollup:v1:{month}:{total}:{count}")
}

#[must_use]
pub fn content_hash_for(month: &str, total: &str, count: i64) -> String {
    hex::encode(Sha256::digest(canonical(month, total, count).as_bytes()))
}

#[derive(Debug, Deserialize)]
pub struct RollupQuery {
    /// Month to aggregate, formatted `YYYY-MM` (UTC).
    pub month: String,
}

#[derive(Debug, Serialize)]
pub struct MonthlyRollupResponse {
    pub month: String,
    pub currency: &'static str,
    /// Cleared gross order total (base currency, 2dp).
    pub gross_total: String,
    pub order_count: i64,
    /// SHA-256 over the canonical payload; the control plane stores this
    /// alongside the rollup row as evidence of what it received.
    pub content_hash: String,
}

/// GET /internal/rollup/monthly?month=YYYY-MM
///
/// Cleared = order status in the post-payment set (paid, processing,
/// shipped, ready_for_collection, delivered, collected). Pending,
/// under-review, cancelled and refunded orders are excluded.
pub async fn monthly_rollup(
    _key: ApiKeyAuth,
    State(state): State<AppState>,
    Query(q): Query<RollupQuery>,
) -> Result<axum::Json<ApiResponse<MonthlyRollupResponse>>, CoreError> {
    _key.require("rollup:read")?;

    let Some((year, month)) = parse_month(&q.month) else {
        return Err(CoreError::BadRequest(
            "month must be formatted YYYY-MM".into(),
        ));
    };

    let (total, count): (Decimal, i64) = sqlx::query_as(
        r"SELECT COALESCE(SUM(total), 0), COUNT(*)
            FROM orders
           WHERE status IN ('paid', 'processing', 'shipped',
                            'ready_for_collection', 'delivered', 'collected')
             AND DATE_TRUNC('month', created_at AT TIME ZONE 'UTC')
                 = DATE_TRUNC('month',
                     MAKE_DATE($1::int, $2::int, 1)::timestamp AT TIME ZONE 'UTC')",
    )
    .bind(year)
    .bind(i64::from(month))
    .fetch_one(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let total_str = total.normalize().to_string();
    let hash_input = canonical(&q.month, &total_str, count);
    let content_hash = hex::encode(Sha256::digest(hash_input.as_bytes()));

    Ok(axum::Json(ApiResponse::ok(MonthlyRollupResponse {
        month: q.month,
        currency: "GBP",
        gross_total: total_str,
        order_count: count,
        content_hash,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_parser_accepts_valid_and_rejects_the_rest() {
        assert_eq!(parse_month("2026-01"), Some((2026, 1)));
        assert_eq!(parse_month("2026-12"), Some((2026, 12)));
        assert_eq!(parse_month("2026-13"), None);
        assert_eq!(parse_month("2026-00"), None);
        assert_eq!(parse_month("26-01"), None);
        assert_eq!(parse_month("2026/01"), None);
        assert_eq!(parse_month(""), None);
    }

    #[test]
    fn canonical_is_stable_and_hash_deterministic() {
        let h1 = content_hash_for("2026-01", "40.48", 3);
        let h2 = content_hash_for("2026-01", "40.48", 3);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert_ne!(
            content_hash_for("2026-01", "40.48", 3),
            content_hash_for("2026-01", "40.49", 3),
            "a one-penny difference must change the evidence hash"
        );
    }
}
