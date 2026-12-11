use axum::Json;
use axum::extract::{Path, Query, State};
use uuid::Uuid;

use crate::middleware::auth::{RequireAdmin, RequireAdminOrManager};
use crate::state::AppState;
use ecom_core::{ApiResponse, CoreError, PaginationParams};

use ecom_db::repositories::customer_repo;

// ── Customer Management ──────────────────────────────────────────

pub async fn list_customers(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    // Two independent `Query` extractors (see [`CustomerQuery`]) — the
    // pagination params must NOT be `#[serde(flatten)]`-ed into the filter
    // struct (that 400s `?page=1` with "invalid type: string, expected u32").
    Query(pagination): Query<PaginationParams>,
    Query(q): Query<CustomerQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(pagination.per_page());
    let offset = i64::try_from(pagination.offset()).unwrap_or(0);

    let filter = customer_repo::CustomerFilter {
        search: q.search.clone(),
        tag: q.tag.clone(),
        exclude_tag: q.exclude_tag.clone(),
        exclude_test: q.exclude_test,
        min_orders: q.min_orders,
        min_spend: q.min_spend,
        sort_by: q.sort_by.clone(),
    };

    let (items, total) = state
        .customer_repo()
        .list(limit, offset, &filter)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
        "page": pagination.page(),
        "per_page": pagination.per_page(),
    }))))
}

pub async fn get_customer(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let customer = state
        .customer_repo()
        .get(user_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Customer not found".into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": customer }),
    )))
}

pub async fn get_customer_orders(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let orders = state
        .customer_repo()
        .get_orders(user_id, limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({ "data": orders }))))
}

pub async fn update_customer_metadata(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
    Json(body): Json<customer_repo::UpdateCustomerMetadata>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let metadata = state
        .customer_repo()
        .update_metadata(user_id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": metadata }),
    )))
}

// ── Stock Adjustments ────────────────────────────────────────────

pub async fn list_stock_adjustments(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<PaginationParams>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let limit = i64::from(q.per_page());
    let offset = i64::try_from(q.offset()).unwrap_or(0);

    let (items, total) = state
        .stock_adjustment_repo()
        .list_all(limit, offset)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "data": items,
        "total": total,
    }))))
}

pub async fn create_stock_adjustment(
    _auth: RequireAdmin,
    State(state): State<AppState>,
    Json(body): Json<customer_repo::CreateStockAdjustment>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let adjustment = state
        .stock_adjustment_repo()
        .create(&body, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "data": adjustment }),
    )))
}

// ── Query Types ──────────────────────────────────────────────────

/// Customer-list filter params (everything except pagination).
///
/// Kept SEPARATE from [`PaginationParams`] (rather than `#[serde(flatten)]`
/// into one struct) because flatten breaks `serde_urlencoded`'s numeric
/// parsing — `?page=1` 400s with "invalid type: string \"1\", expected u32"
/// under a flattened `Option<u32>` (serde buffers flattened values as
/// `Content::Str`, defeating string→number coercion). Same fix as the
/// products listing — see `routes/products.rs` `VendorFilter`.
#[derive(Debug, serde::Deserialize, Default)]
pub struct CustomerQuery {
    pub search: Option<String>,
    pub tag: Option<String>,
    /// Exclude customers carrying this tag (admin UI "Non-test" filter).
    pub exclude_tag: Option<String>,
    /// Exclude test-domain emails (`TEST_EMAIL_DOMAINS`) — the admin UI's
    /// "Hide test emails" checkbox. Tag filters miss untagged e2e accounts.
    #[serde(default)]
    pub exclude_test: Option<bool>,
    pub min_orders: Option<i32>,
    pub min_spend: Option<f64>,
    pub sort_by: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: `/admin/customers?page=1&per_page=20&sort_by=recent`
    /// used to 400 ("invalid type: string \"1\", expected u32") when the
    /// pagination params were `#[serde(flatten)]`-ed into `CustomerQuery`.
    /// The handler now extracts [`PaginationParams`] and [`CustomerQuery`]
    /// independently, exactly as axum does over the same query string.
    #[test]
    fn production_query_string_parses_into_both_extractors() {
        const Q: &str = "page=1&per_page=20&sort_by=recent";

        let pagination: PaginationParams =
            serde_urlencoded::from_str(Q).expect("pagination extractor must accept the query");
        assert_eq!(pagination.page, Some(1));
        assert_eq!(pagination.per_page, Some(20));
        assert_eq!(pagination.page(), 1);
        assert_eq!(pagination.per_page(), 20);

        let filter: CustomerQuery =
            serde_urlencoded::from_str(Q).expect("filter extractor must accept the query");
        assert_eq!(filter.sort_by.as_deref(), Some("recent"));
        assert!(filter.search.is_none());
    }

    /// The admin UI's other combos (search + per-page + sort) must keep
    /// parsing, including the numeric filter fields.
    #[test]
    fn search_and_numeric_filters_parse() {
        let filter: CustomerQuery = serde_urlencoded::from_str(
            "page=3&per_page=50&search=jane&min_orders=2&min_spend=129.99&sort_by=spend",
        )
        .expect("filter extractor must accept search + numeric filters");
        assert_eq!(filter.search.as_deref(), Some("jane"));
        assert_eq!(filter.min_orders, Some(2));
        assert_eq!(filter.min_spend, Some(129.99));
        assert_eq!(filter.sort_by.as_deref(), Some("spend"));
    }

    /// Regression: the admin UI's Test/Non-test segmentation sends
    /// `tag=test` / `exclude_tag=test`; both must parse alongside
    /// pagination without the flatten bug resurfacing.
    #[test]
    fn tag_and_exclude_tag_filters_parse() {
        let filter: CustomerQuery =
            serde_urlencoded::from_str("page=1&per_page=20&tag=test&exclude_tag=test")
                .expect("filter extractor must accept tag + exclude_tag");
        assert_eq!(filter.tag.as_deref(), Some("test"));
        assert_eq!(filter.exclude_tag.as_deref(), Some("test"));
    }

    #[test]
    fn exclude_test_flag_parses() {
        let filter: CustomerQuery =
            serde_urlencoded::from_str("page=1&per_page=20&exclude_test=true&exclude_tag=test")
                .expect("filter extractor must accept exclude_test");
        assert_eq!(filter.exclude_test, Some(true));
        assert_eq!(filter.exclude_tag.as_deref(), Some("test"));
    }
}
