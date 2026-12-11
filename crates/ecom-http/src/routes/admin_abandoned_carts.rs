use axum::Json;
use axum::extract::{Query, State};
use chrono::{Duration, Utc};
use ecom_core::{CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::order_repo::AbandonedCartFilters;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_abandoned_carts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(filters): Query<AbandonedCartFilters>,
) -> Result<
    Json<PaginatedResponse<ecom_db::repositories::order_repo::AbandonedCartCandidate>>,
    CoreError,
> {
    let hours = state.config().abandoned_cart_hours;
    let cutoff = Utc::now() - Duration::hours(hours);
    let repo = state.order_repo();
    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(20).clamp(1, 100);
    let (rows, total) = repo.list_abandoned_carts(cutoff, &filters).await?;
    let params = PaginationParams {
        page: Some(page),
        per_page: Some(per_page),
    };
    Ok(Json(PaginatedResponse::new(
        rows,
        total.cast_unsigned(),
        &params,
    )))
}
