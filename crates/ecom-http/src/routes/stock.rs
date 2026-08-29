use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};

use crate::middleware::auth::RequireAdminOrManager;
use ecom_db::repositories::batch_repo::ExpiringBatchAlert;
use ecom_db::repositories::product_repo::LowStockItem;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

pub async fn check_stock(
    State(state): State<AppState>,
    Path(variant_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let stock = state
        .product_repo()
        .get_variant_stock(variant_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Variant not found".into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "variant_id": variant_id.to_string(),
        "stock": stock,
        "in_stock": stock > 0,
    }))))
}

pub async fn bulk_stock(
    State(state): State<AppState>,
    Json(body): Json<BulkStockRequest>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, CoreError> {
    let repo = state.product_repo();
    let mut results = Vec::with_capacity(body.variant_ids.len());
    for id in &body.variant_ids {
        let row = repo.get_variant_stock(*id).await;
        let (stock, found) = match row {
            Ok(Some(s)) => (s, true),
            _ => (0, false),
        };
        results.push(serde_json::json!({
            "variant_id": id.to_string(),
            "stock": stock,
            "in_stock": stock > 0,
            "found": found,
        }));
    }
    Ok(Json(ApiResponse::ok(results)))
}

#[derive(Debug, Deserialize)]
pub struct BulkStockRequest {
    pub variant_ids: Vec<Uuid>,
}

/// GET /api/v1/stock/alerts - low stock and expiring batches (admin only)
pub async fn stock_alerts(
    State(state): State<AppState>,
    _auth: RequireAdminOrManager,
) -> Result<Json<ApiResponse<StockAlerts>>, CoreError> {
    let low_stock = state.product_repo().list_low_stock(10).await?;
    let expiring_batches = state.batch_repo().list_expiring_alerts(30).await?;

    Ok(Json(ApiResponse::ok(StockAlerts {
        low_stock,
        expiring_batches,
    })))
}

#[derive(Debug, Serialize)]
pub struct StockAlerts {
    pub low_stock: Vec<LowStockItem>,
    pub expiring_batches: Vec<ExpiringBatchAlert>,
}
