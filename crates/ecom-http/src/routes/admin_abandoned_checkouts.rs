use axum::Json;
use axum::extract::{Query, State};
use ecom_core::{CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::checkout_session_repo::CheckoutSessionFilters;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

pub async fn list_abandoned_checkouts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(filters): Query<CheckoutSessionFilters>,
) -> Result<
    Json<PaginatedResponse<ecom_db::repositories::checkout_session_repo::CheckoutSessionRow>>,
    CoreError,
> {
    if let Some(ref s) = filters.status
        && !matches!(s.as_str(), "abandoned" | "converted" | "all")
    {
        return Err(CoreError::Validation("Invalid status filter".into()));
    }
    let repo = state.checkout_session_repo();
    let page = filters.page.unwrap_or(1).max(1);
    let per_page = filters.per_page.unwrap_or(20).clamp(1, 100);
    let (rows, total) = repo.list_abandoned(&filters).await?;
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
