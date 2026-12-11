use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use ecom_core::enums::BatchStatus;
use ecom_core::filter::{BatchesSortColumn, ListBatchesFilter, SortOrder};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::batch_repo::{
    BatchRow, BatchStatusCount, BatchSummary, BatchVariantStockRow, CreateBatch, UpdateBatch,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::services::batch_service::BatchService;
use crate::state::AppState;

/// Query params for `GET /admin/batches`.
#[derive(serde::Deserialize)]
pub struct ListBatchesQuery {
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub per_page: Option<u32>,
    #[serde(default)]
    pub include_deleted: Option<bool>,
    /// Free-text substring filter on `batch_number` (case-insensitive).
    #[serde(default)]
    pub search: Option<String>,
    /// Restrict to a specific batch status. One of: `active`, `quarantined`,
    /// `recalled`, `expired`, `consumed`. Invalid values return 400.
    #[serde(default)]
    pub status: Option<String>,
    /// Restrict to a specific product variant UUID.
    #[serde(default)]
    pub product_variant_id: Option<Uuid>,
    /// Only batches expiring within 30 days (server-side, pagination-safe).
    #[serde(default)]
    pub expiring_soon: Option<bool>,
    /// Only batches without an own purity COA URL.
    #[serde(default)]
    pub missing_purity_coa: Option<bool>,
    /// Only batches below 10% remaining stock.
    #[serde(default)]
    pub low_stock: Option<bool>,
    /// Column to sort by. One of: `created_at`, `batch_number`, `expiry_date`.
    /// Defaults to `created_at` if omitted.
    #[serde(default)]
    pub sort_by: Option<String>,
    /// Sort direction. One of: `asc`, `desc`. Defaults to `desc` if omitted.
    #[serde(default)]
    pub sort_order: Option<String>,
}

impl ListBatchesQuery {
    /// Parse the query string fields into a typed [`ListBatchesFilter`]
    /// and return the pagination alongside it.
    ///
    /// Returns [`CoreError::BadRequest`] if any enum field contains an
    /// invalid value (e.g. `?status=foo` or `?sort_by=bar`).
    ///
    /// Takes `self` by value (Rust `into_*` convention) so the caller
    /// doesn't need to clone the query before consuming it.
    pub fn into_filter(self) -> Result<(ListBatchesFilter, PaginationParams), CoreError> {
        let pagination = PaginationParams {
            page: self.page,
            per_page: self.per_page,
        };
        let status = match self.status.as_deref() {
            Some(s) => Some(
                s.parse::<BatchStatus>()
                    .map_err(|e| CoreError::BadRequest(format!("invalid `status` value: {e}")))?,
            ),
            None => None,
        };
        let sort_by = match self.sort_by.as_deref() {
            Some(s) => Some(
                s.parse::<BatchesSortColumn>()
                    .map_err(|e| CoreError::BadRequest(format!("invalid `sort_by` value: {e}")))?,
            ),
            None => None,
        };
        let sort_order =
            match self.sort_order.as_deref() {
                Some(s) => Some(s.parse::<SortOrder>().map_err(|e| {
                    CoreError::BadRequest(format!("invalid `sort_order` value: {e}"))
                })?),
                None => None,
            };
        let filter = ListBatchesFilter {
            search: self.search,
            status,
            product_variant_id: self.product_variant_id,
            expiring_soon: self.expiring_soon.unwrap_or(false),
            missing_purity_coa: self.missing_purity_coa.unwrap_or(false),
            low_stock: self.low_stock.unwrap_or(false),
            sort_by: sort_by.unwrap_or_default(),
            sort_order: sort_order.unwrap_or_default(),
        };
        Ok((filter, pagination))
    }
}

pub async fn list_batches(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<ListBatchesQuery>,
) -> Result<Json<PaginatedResponse<BatchRow>>, CoreError> {
    let include_deleted = q.include_deleted.unwrap_or(false);
    let (filter, pagination) = q.into_filter()?;
    let repo = state.batch_repo();
    let (batches, total) = repo.list(&filter, &pagination, include_deleted).await?;
    Ok(Json(PaginatedResponse::new(
        batches,
        total.cast_unsigned(),
        &pagination,
    )))
}

/// Query params for `GET /admin/batches/{id}` — `include_deleted` lets the
/// admin page view a soft-deleted batch detail without reviving it.
#[derive(serde::Deserialize, Default)]
pub struct GetBatchQuery {
    #[serde(default)]
    pub include_deleted: Option<bool>,
}

pub async fn get_batch(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<GetBatchQuery>,
) -> Result<Json<ApiResponse<BatchRow>>, CoreError> {
    let include_deleted = q.include_deleted.unwrap_or(false);
    let repo = state.batch_repo();
    let batch = repo
        .find_by_id(id, include_deleted)
        .await?
        .ok_or_else(|| CoreError::NotFound("Batch not found".into()))?;
    Ok(Json(ApiResponse::ok(batch)))
}

pub async fn create_batch(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateBatch>,
) -> Result<Json<ApiResponse<BatchRow>>, CoreError> {
    let repo = state.batch_repo();
    let batch = repo.create(body).await.map_err(|e| {
        if let sqlx::Error::Database(ref dbe) = e
            && dbe.code().as_deref() == Some("23505")
        {
            return CoreError::Conflict(
                "Batch number already exists. Each batch number must be unique.".into(),
            );
        }
        CoreError::from(e)
    })?;
    Ok(Json(ApiResponse::ok(batch)))
}

pub async fn update_batch(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: axum::http::HeaderMap,
    Json(body): Json<UpdateBatch>,
) -> Result<Json<ApiResponse<BatchRow>>, CoreError> {
    let if_unmodified_since = headers
        .get("if-unmodified-since")
        .and_then(|v| v.to_str().ok());

    // Delegate OCC check + status_history append to the service layer so
    // the route handler stays purely an HTTP concern.
    let service = BatchService::new(state.batch_repo().as_ref());
    let batch = service.update_batch(id, body, if_unmodified_since).await?;
    Ok(Json(ApiResponse::ok(batch)))
}

pub async fn delete_batch(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.batch_repo();
    let deleted = repo.delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Batch not found".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

pub async fn list_expiring(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExpiringParams>,
) -> Result<Json<ApiResponse<Vec<BatchRow>>>, CoreError> {
    let repo = state.batch_repo();
    let days = params.days.unwrap_or(30);
    let batches = repo.list_expiring(days).await?;
    Ok(Json(ApiResponse::ok(batches)))
}

pub async fn get_batch_stock(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<BatchVariantStockRow>>>, CoreError> {
    let repo = state.batch_repo();
    let stock = repo.get_variant_stock(id).await?;
    Ok(Json(ApiResponse::ok(stock)))
}

/// GET /admin/batches/{id}/reservations — the active reservations against
/// one batch, oldest first. Age is the leak signal: reservations the
/// timeout worker should have released sit at the top (`RESEARCH_LOOP`
/// cycle 7, iteration 1).
pub async fn get_batch_reservations(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::batch_repo::BatchReservationRow>>>, CoreError>
{
    let reservations =
        ecom_db::repositories::batch_repo::list_batch_reservations(state.pool(), id, 200).await?;
    Ok(Json(ApiResponse::ok(reservations)))
}

pub async fn recalculate_stock(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.batch_repo();
    let updated = repo.recalculate_variant_stock().await?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({"updated": updated}),
    )))
}

pub async fn batches_by_product(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<Vec<BatchWithStock>>>, CoreError> {
    let repo = state.batch_repo();
    let batches = repo.list_by_product_variant(product_id).await?;
    let stock = repo.get_variant_stock(product_id).await?;

    let result: Vec<BatchWithStock> = batches
        .into_iter()
        .map(|batch| {
            let allocations: Vec<BatchVariantStockRow> = stock
                .iter()
                .filter(|s| s.batch_id == batch.id)
                .cloned()
                .collect();
            BatchWithStock { batch, allocations }
        })
        .collect();

    Ok(Json(ApiResponse::ok(result)))
}

#[derive(Debug, Serialize)]
pub struct BatchExpiryDashboard {
    pub critical: Vec<BatchRow>,
    pub warning: Vec<BatchRow>,
    pub info: Vec<BatchRow>,
    pub total_expiring: usize,
}

/// GET /api/v1/admin/batches/expiry - batch expiry dashboard
pub async fn batch_expiry_dashboard(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<BatchExpiryDashboard>>, CoreError> {
    let repo = state.batch_repo();

    let critical = repo.list_critical_expiry().await?;
    let warning = repo.list_warning_expiry().await?;
    let info = repo.list_info_expiry().await?;

    let total_expiring = critical.len() + warning.len() + info.len();

    Ok(Json(ApiResponse::ok(BatchExpiryDashboard {
        critical,
        warning,
        info,
        total_expiring,
    })))
}

#[derive(Debug, serde::Serialize)]
pub struct BatchWithStock {
    pub batch: BatchRow,
    pub allocations: Vec<BatchVariantStockRow>,
}

#[derive(Debug, Deserialize)]
pub struct ExpiringParams {
    pub days: Option<i32>,
}

/// POST /api/v1/admin/batches/:id/coa - upload COA document (multipart)
pub async fn upload_coa(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    mut multipart: Multipart,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.batch_repo();
    let mut doc_url = String::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| CoreError::BadRequest(format!("Multipart error: {e}")))?
    {
        let name = field.name().unwrap_or("file").to_string();
        let filename = field.file_name().map_or_else(
            || "document.pdf".to_string(),
            std::string::ToString::to_string,
        );

        if name == "file" {
            let content_type = field
                .content_type()
                .unwrap_or("application/pdf")
                .to_string();

            // Validate file type
            if !content_type.starts_with("application/pdf") && !content_type.starts_with("image/") {
                return Err(CoreError::BadRequest(
                    "Only PDF and image files are allowed".into(),
                ));
            }

            // Read file data
            let data = field
                .bytes()
                .await
                .map_err(|e| CoreError::BadRequest(format!("Failed to read file: {e}")))?;

            // Store the file info (in production, upload to object storage)
            doc_url = format!("/uploads/coa/{id}/{filename}");

            // Update batch with COA URL
            repo.update_coa_document(id, &doc_url).await?;

            // Write an audit trail entry so COA changes are traceable.
            // Uses the existing audit_logs table — no new schema needed.
            // Audit insert failures are logged but don't block the upload.
            if let Err(e) = state
                .audit_repo()
                .insert(
                    None,
                    "coa_uploaded",
                    "batch",
                    Some(id),
                    Some(&serde_json::json!({"url": doc_url, "filename": filename})),
                )
                .await
            {
                tracing::warn!(%e, batch_id = %id, "Failed to write COA audit entry");
            }

            tracing::info!(
                batch_id = %id,
                filename = %filename,
                size = data.len(),
                content_type = %content_type,
                "COA document uploaded"
            );
        }
    }

    if doc_url.is_empty() {
        return Err(CoreError::BadRequest("No file provided".into()));
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "url": doc_url,
        "uploaded": true
    }))))
}

/// GET /api/v1/admin/batches/:id/coa - download COA document
pub async fn download_coa(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.batch_repo();

    let coa_url = repo
        .get_coa_document(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Batch not found".into()))?;

    let url = coa_url.ok_or_else(|| CoreError::NotFound("No COA document uploaded".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "url": url,
        "filename": format!("coa-{id}.pdf"),
    }))))
}

/// GET /api/v1/admin/batches/:id/certificates - get batch certificates
pub async fn get_batch_certificates(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<GetBatchQuery>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let include_deleted = q.include_deleted.unwrap_or(false);
    let repo = state.batch_repo();
    let batch = repo
        .get_batch_with_certificates(id, include_deleted)
        .await?
        .ok_or_else(|| CoreError::NotFound("Batch not found".into()))?;
    // Preserve the original envelope shape — frontend consumers depend on
    // the `{"certificates": ..., "test_methods": ...}` contract. Two-key
    // surface is the minimum; status / batch metadata is already available
    // via `GET /admin/batches/{id}`.
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "certificates": batch.certificates.unwrap_or(serde_json::json!([])),
        "test_methods": batch.test_methods.unwrap_or(serde_json::json!([])),
    }))))
}

/// POST /api/v1/admin/batches/:id/status - update batch status with history
pub async fn update_batch_status(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateStatusRequest>,
) -> Result<Json<ApiResponse<BatchRow>>, CoreError> {
    let repo = state.batch_repo();
    let batch = repo
        .update_batch_status_with_history(id, &body.status, &body.user_id)
        .await?;
    Ok(Json(ApiResponse::ok(batch)))
}

/// GET /api/v1/admin/batches/expiring-alerts - get expiring batches with alerts
pub async fn expiring_batches_with_alerts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ExpiringParams>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, CoreError> {
    let repo = state.batch_repo();
    let days = params.days.unwrap_or(90);
    let batches = repo.get_expiring_batches_with_alerts(days).await?;

    let result: Vec<serde_json::Value> = batches
        .into_iter()
        .map(|b| {
            serde_json::json!({
                "batch": b.batch,
                "days_until_expiry": b.days_until_expiry,
                "alert_level": b.alert_level,
            })
        })
        .collect();

    Ok(Json(ApiResponse::ok(result)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateStatusRequest {
    pub status: String,
    pub user_id: String,
}

/// GET /api/v1/admin/batches/counts — status-count summary for dashboard footer.
pub async fn batch_counts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<BatchStatusCount>>>, CoreError> {
    let repo = state.batch_repo();
    let counts = repo.count_by_status().await?;
    Ok(Json(ApiResponse::ok(counts)))
}

/// GET /api/v1/admin/batches/summary — ops tile counts for the admin page.
///
/// Returns exact server-side counts for recalled/quarantined, expiring
/// ≤30 days, missing own purity COA, and low-stock batches — independent
/// of list pagination.
pub async fn batch_summary(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<BatchSummary>>, CoreError> {
    let repo = state.batch_repo();
    let summary = repo.summary().await?;
    Ok(Json(ApiResponse::ok(summary)))
}
