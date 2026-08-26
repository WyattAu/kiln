//! Public trust-surface endpoints: verified-purchase review feed for the
//! storefront homepage, and third-party-verification stats (Janoshik count)
//! for the authority band.

use axum::Json;
use axum::extract::State;
use serde::Serialize;
use sqlx::postgres::PgPool;

use ecom_core::ApiResponse;
use ecom_core::CoreError;

use crate::state::AppState;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct HomepageReview {
    pub reviewer_name: String,
    pub rating: i32,
    pub title: Option<String>,
    pub body: String,
    pub verified_purchase: bool,
    pub product_name: String,
    pub product_slug: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// `GET /api/v1/reviews/featured?limit=6`
///
/// Latest approved, verified-purchase reviews across all products for the
/// homepage social-proof section. Only verified purchases — the homepage
/// never shows unverified claims.
pub async fn featured_reviews(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<Vec<HomepageReview>>>, CoreError> {
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(6)
        .clamp(1, 12);
    let pool: &PgPool = state.pool();
    let rows = sqlx::query_as::<_, HomepageReview>(
        r"SELECT COALESCE(u.first_name || ' ' || LEFT(u.last_name, 1) || '.', 'Verified customer') AS reviewer_name,
                 r.rating, r.title, r.body, r.verified_purchase,
                 p.name AS product_name, p.slug AS product_slug, r.created_at
            FROM product_reviews r
            JOIN products p ON p.id = r.product_id
            LEFT JOIN users u ON u.id = r.user_id
           WHERE r.is_approved = true AND r.verified_purchase = true
           ORDER BY r.created_at DESC
           LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(rows)))
}

#[derive(Debug, Serialize)]
pub struct TrustStats {
    /// Products with at least one Janoshik-verified assay constituent.
    pub janoshik_verified_products: i64,
    /// Total Janoshik verification entries across the catalog.
    pub janoshik_test_count: i64,
    /// Mean purity across assay constituents (percent).
    pub avg_purity_percent: Option<rust_decimal::Decimal>,
    /// Approved verified-purchase reviews.
    pub verified_review_count: i64,
    /// Mean review rating.
    pub avg_review_rating: Option<rust_decimal::Decimal>,
}

/// `GET /api/v1/trust/stats`
///
/// Aggregated third-party-verification figures powering the homepage
/// authority band. Derived live from assay data + approved reviews.
pub async fn trust_stats(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<TrustStats>>, CoreError> {
    let pool: &PgPool = state.pool();
    let (janoshik_products, janoshik_tests, avg_purity): (i64, i64, Option<rust_decimal::Decimal>) =
        sqlx::query_as(
            r"SELECT COUNT(DISTINCT p.id),
                      COUNT(x.janoshik_test_id),
                      AVG(NULLIF(x.purity_percent, '')::numeric)
                 FROM products p
                 CROSS JOIN LATERAL jsonb_to_recordset(
                     CASE WHEN jsonb_typeof(p.assay_constituents) = 'array'
                          THEN p.assay_constituents ELSE '[]'::jsonb END
                 ) AS x(purity_percent text, verified_by_janoshik boolean, janoshik_test_id text)
                WHERE p.is_active = true AND x.verified_by_janoshik = true",
        )
        .fetch_one(pool)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let (review_count, avg_rating): (i64, Option<rust_decimal::Decimal>) = sqlx::query_as(
        r"SELECT COUNT(*), AVG(rating)::numeric
             FROM product_reviews WHERE is_approved = true AND verified_purchase = true",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(TrustStats {
        janoshik_verified_products: janoshik_products,
        janoshik_test_count: janoshik_tests,
        avg_purity_percent: avg_purity.map(|v| v.round_dp(1)),
        verified_review_count: review_count,
        avg_review_rating: avg_rating.map(|v| v.round_dp(1)),
    })))
}
