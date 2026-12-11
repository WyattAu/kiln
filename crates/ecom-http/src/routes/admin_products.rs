use std::path::{Path as StdPath, PathBuf};

use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use ecom_core::types::{ProductAssayConstituent, validate_assay_constituents};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::product_repo::{
    CreateProduct, ProductRow, ProductWithVariants, RankingProductRow, UpdateProduct, VariantRow,
};
use media_kit::encode::OutFormat;
use media_kit::meta::{Limits, enforce_limits};
use media_kit::resize::{Filter, Fit};
use media_kit::sniff;
use media_kit::variants::{Variant, VariantSet};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

const MAX_FILE_SIZE: u64 = 5 * 1024 * 1024;
const MAX_FILES: usize = 10;
const UPLOAD_BASE: &str = "uploads/products";
const WEBP_QUALITY: f32 = 80.0;

fn normalize_product_slug(slug: &str) -> Result<String, CoreError> {
    let normalized = slug.trim().to_ascii_lowercase();
    let valid = !normalized.is_empty()
        && normalized.len() <= 120
        && !normalized.starts_with('-')
        && !normalized.ends_with('-')
        && normalized
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');

    if !valid {
        return Err(CoreError::BadRequest(
            "Slug must be 1–120 characters using lowercase letters, numbers, and hyphens, without leading or trailing hyphens".into(),
        ));
    }

    Ok(normalized)
}

fn map_product_write_error(error: impl Into<CoreError>) -> CoreError {
    match error.into() {
        CoreError::Conflict(_) => {
            CoreError::Conflict("A product with that slug already exists".into())
        }
        other => other,
    }
}

fn uploads_dir() -> PathBuf {
    PathBuf::from(UPLOAD_BASE)
}

fn product_uploads_dir(product_id: &Uuid) -> PathBuf {
    uploads_dir().join(product_id.to_string())
}

fn product_key_prefix(product_id: &Uuid) -> String {
    format!("{UPLOAD_BASE}/{product_id}")
}

/// Product image variants: thumb/medium/large at 200/800/1920, lossy WebP.
/// Aspect-preserving fits never upscale a smaller source.
fn product_variants() -> VariantSet {
    VariantSet::new()
        .with(
            Variant::new(
                "thumb",
                Fit::MaxSide(200),
                OutFormat::WebP(Some(WEBP_QUALITY)),
            )
            .filter(Filter::Lanczos3),
        )
        .with(
            Variant::new(
                "medium",
                Fit::Width(800),
                OutFormat::WebP(Some(WEBP_QUALITY)),
            )
            .filter(Filter::Lanczos3),
        )
        .with(
            Variant::new(
                "large",
                Fit::Width(1920),
                OutFormat::WebP(Some(WEBP_QUALITY)),
            )
            .filter(Filter::Lanczos3),
        )
}

/// Sniff the upload's real type and enforce size/dimension limits
/// (decompression-bomb guard) before any decode happens.
fn validate_upload(data: &[u8]) -> Result<sniff::Format, CoreError> {
    let format = sniff::sniff(data)
        .ok_or_else(|| CoreError::BadRequest("Only JPG, PNG, and WebP files are allowed".into()))?;
    if !matches!(
        format,
        sniff::Format::Jpeg | sniff::Format::Png | sniff::Format::WebP
    ) {
        return Err(CoreError::BadRequest(
            "Only JPG, PNG, and WebP files are allowed".into(),
        ));
    }
    enforce_limits(data, &Limits::new().max_bytes(MAX_FILE_SIZE))
        .map_err(|e| CoreError::BadRequest(format!("Invalid image: {e}")))?;
    Ok(format)
}

/// Decode the upload and write the three WebP variants off the async runtime
/// (decode/encode are blocking work), then persist each variant through the
/// configured [`ProductStorage`](crate::storage::ProductStorage).
async fn write_variants(
    storage: &dyn crate::storage::ProductStorage,
    key_prefix: &str,
    file_id: Uuid,
    data: bytes::Bytes,
) -> Result<(), CoreError> {
    let generated = tokio::task::spawn_blocking(move || -> Result<_, CoreError> {
        let img = image::load_from_memory(&data)
            .map_err(|e| CoreError::BadRequest(format!("Invalid image: {e}")))?;
        product_variants()
            .generate(&img)
            .map_err(|e| CoreError::Internal(anyhow::anyhow!("WebP encode failed: {e}")))
    })
    .await
    .map_err(|e| CoreError::Internal(anyhow::anyhow!("Image processing task failed: {e}")))??;

    for (name, _, bytes) in &generated {
        let key = format!("{key_prefix}/{file_id}_{name}.webp");
        storage
            .put(&key, bytes)
            .await
            .map_err(|e| CoreError::Internal(anyhow::anyhow!("File write failed: {e}")))?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct UploadResponse {
    pub urls: Vec<String>,
}

pub async fn upload_images(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    mut multipart: Multipart,
) -> Result<Json<ApiResponse<UploadResponse>>, CoreError> {
    let repo = state.product_repo();
    let exists = repo.exists(id).await?;
    if !exists {
        return Err(CoreError::NotFound("Product not found".into()));
    }

    let key_prefix = product_key_prefix(&id);

    let mut urls: Vec<String> = Vec::new();
    let mut file_count: usize = 0;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| CoreError::BadRequest(format!("Multipart error: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        if name != "files" {
            continue;
        }

        file_count += 1;
        if file_count > MAX_FILES {
            return Err(CoreError::BadRequest(format!(
                "Too many files. Maximum is {MAX_FILES}"
            )));
        }

        let data = field
            .bytes()
            .await
            .map_err(|e| CoreError::BadRequest(format!("Failed to read file: {e}")))?;

        if data.len() as u64 > MAX_FILE_SIZE {
            return Err(CoreError::BadRequest(format!(
                "File too large ({size} bytes). Maximum is {MAX_FILE_SIZE} bytes",
                size = data.len()
            )));
        }

        let img_type = validate_upload(&data)?;

        let file_id = Uuid::new_v4();

        write_variants(
            state.product_storage().as_ref(),
            &key_prefix,
            file_id,
            data.clone(),
        )
        .await?;

        let orig_key = format!("{key_prefix}/{file_id}_original.{}", img_type.extension());
        state
            .product_storage()
            .put(&orig_key, &data)
            .await
            .map_err(|e| CoreError::Internal(anyhow::anyhow!("File write failed: {e}")))?;

        let url = format!("/{UPLOAD_BASE}/{id}/{file_id}_large.webp");
        urls.push(url);
    }

    if urls.is_empty() {
        return Err(CoreError::BadRequest("No files uploaded".into()));
    }

    let existing = repo
        .get_images(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    let mut images_array = existing.as_array().cloned().unwrap_or_default();

    for url in &urls {
        images_array.push(serde_json::Value::String(url.clone()));
    }

    let new_images = serde_json::Value::Array(images_array);
    repo.update_images(id, &new_images).await?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;

    Ok(Json(ApiResponse::ok(UploadResponse { urls })))
}

pub async fn delete_image(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path((id, index)): Path<(Uuid, usize)>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.product_repo();

    let existing = repo
        .get_images(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    let images_array = existing
        .as_array()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("images is not an array")))?;

    if index >= images_array.len() {
        return Err(CoreError::BadRequest(format!(
            "Index {index} out of bounds (has {} images)",
            images_array.len()
        )));
    }

    let removed_url = images_array[index]
        .as_str()
        .ok_or_else(|| CoreError::Internal(anyhow::anyhow!("Image URL is not a string")))?;

    let removed_path = removed_url.strip_prefix('/').unwrap_or(removed_url);

    let base_name = StdPath::new(removed_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let product_dir = product_uploads_dir(&id);
    if product_dir.exists() {
        let prefix = base_name.to_string();
        if let Ok(entries) = std::fs::read_dir(&product_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name();
                if let Some(f_str) = fname.to_str()
                    && f_str.starts_with(&prefix)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    let mut new_array = images_array.clone();
    new_array.remove(index);
    let new_images = serde_json::Value::Array(new_array);

    repo.update_images(id, &new_images).await?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "deleted": true,
        "remaining": new_images.as_array().map_or(0, std::vec::Vec::len),
    }))))
}

/// Query params for `GET /api/v1/admin/products`.
#[derive(Debug, serde::Deserialize)]
pub struct ListProductsQuery {
    #[serde(default)]
    pub page: Option<u32>,
    #[serde(default)]
    pub per_page: Option<u32>,
    /// Case-insensitive substring filter over product name, slug, and
    /// aliases (`other_names` / `hidden_names`). Omitted or empty lists
    /// every product, including inactive ones.
    #[serde(default)]
    pub search: Option<String>,
}

pub async fn list_products(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(q): Query<ListProductsQuery>,
) -> Result<Json<PaginatedResponse<ProductRow>>, CoreError> {
    // Trim so a stray trailing space (e.g. a `+` decoded as space) still
    // matches — `nad ` filters exactly like `nad`.
    let search = q.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let params = PaginationParams {
        page: q.page,
        per_page: q.per_page,
    };
    let repo = state.product_repo();
    let (products, total) = repo
        .search_all(
            search,
            i64::from(params.page()),
            i64::from(params.per_page()),
        )
        .await?;
    Ok(Json(PaginatedResponse::new(
        products,
        total.cast_unsigned(),
        &params,
    )))
}

pub async fn get_product(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<ProductWithVariants>>, CoreError> {
    let repo = state.product_repo();
    let product = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;

    let variants = repo.list_variants_by_product(id).await?;

    Ok(Json(ApiResponse::ok(ProductWithVariants {
        product,
        variants,
    })))
}

pub async fn create_product(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(mut body): Json<CreateProduct>,
) -> Result<Json<ApiResponse<ProductRow>>, CoreError> {
    body.slug = normalize_product_slug(&body.slug)?;
    if let Some(assays) = body.assay_constituents.as_ref() {
        let parsed: Vec<ProductAssayConstituent> = serde_json::from_value(assays.clone())
            .map_err(|e| CoreError::BadRequest(format!("Invalid assay payload: {e}")))?;
        validate_assay_constituents(&parsed)?;
    }
    let repo = state.product_repo();
    let product = repo.create(body).await.map_err(map_product_write_error)?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;

    Ok(Json(ApiResponse::ok(product)))
}

pub async fn update_product(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(mut body): Json<UpdateProduct>,
) -> Result<Json<ApiResponse<ProductRow>>, CoreError> {
    if let Some(assays) = body.assay_constituents.as_ref() {
        let parsed: Vec<ProductAssayConstituent> = serde_json::from_value(assays.clone())
            .map_err(|e| CoreError::BadRequest(format!("Invalid assay payload: {e}")))?;
        validate_assay_constituents(&parsed)?;
    }
    let repo = state.product_repo();
    let previous = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Product not found".into()))?;
    if let Some(slug) = body.slug.as_deref() {
        let normalized = normalize_product_slug(slug)?;
        if normalized != previous.slug
            && let Some(owner_id) = repo.find_slug_owner(&normalized).await?
            && owner_id != previous.id
        {
            // A historical slug is reserved only when a DIFFERENT product
            // previously used it. The same product may reclaim a slug it
            // previously owned (e.g. reverting a rename).
            return Err(CoreError::Conflict(
                "That slug was previously used by another product and is reserved".into(),
            ));
        }
        body.slug = Some(normalized);
    }
    let product = repo
        .update(id, body)
        .await
        .map_err(map_product_write_error)?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;
    cache.invalidate("products:related:*").await;
    cache.invalidate("products:similar:*").await;
    cache
        .invalidate(&format!("products:slug:{}", previous.slug))
        .await;
    cache
        .invalidate(&format!("products:full:{}", previous.slug))
        .await;

    Ok(Json(ApiResponse::ok(product)))
}

pub async fn delete_product(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.product_repo();
    let deleted = repo.delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Product not found".into()));
    }

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;

    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

pub async fn create_variant(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(product_id): Path<Uuid>,
    Json(body): Json<CreateVariantRequest>,
) -> Result<Json<ApiResponse<VariantRow>>, CoreError> {
    let repo = state.product_repo();
    let variant = repo
        .create_variant(
            product_id,
            &body.name,
            &body.sku,
            body.price,
            body.stock,
            body.mass,
            body.compare_at_price,
            body.image_url.as_deref(),
            body.is_vegetarian,
            body.is_vegan,
            body.is_halal,
            body.is_gluten_free,
        )
        .await?;

    // Variant changes recalculate the parent product's display fields, which
    // feed every public listing/detail endpoint.
    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;

    Ok(Json(ApiResponse::ok(variant)))
}

pub async fn update_variant(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateVariantRequest>,
) -> Result<Json<ApiResponse<VariantRow>>, CoreError> {
    let repo = state.product_repo();
    let variant = repo
        .update_variant(
            id,
            body.name.as_deref(),
            body.sku.as_deref(),
            body.price,
            body.stock,
            body.is_active,
            body.mass,
            body.image_url.as_deref(),
            body.compare_at_price,
            body.is_vegetarian,
            body.is_vegan,
            body.is_halal,
            body.is_gluten_free,
            body.allergens.clone(),
        )
        .await?;

    // Variant changes recalculate the parent product's display fields, which
    // feed every public listing/detail endpoint.
    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;

    Ok(Json(ApiResponse::ok(variant)))
}

/// `GET /api/v1/admin/variants/batch?ids=...`
///
/// Batch-fetch variants for multiple product IDs in a single request.
/// Replaces the frontend 1+N fan-out that previously called
/// `GET /admin/products/{id}` once per product.
pub async fn batch_variants(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<BatchVariantsQuery>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, CoreError> {
    let ids: Vec<Uuid> = params
        .ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Uuid::parse_str)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CoreError::BadRequest(format!("Invalid UUID in `ids`: {e}")))?;

    let repo = state.product_repo();
    let variants = repo.list_variants_by_product_ids(&ids).await?;

    // Merge live 86-state (`menu_item_ops`) into each row so the admin UI
    // renders the real availability instead of a hardcoded default.
    let variant_ids: Vec<Uuid> = variants.iter().map(|v| v.id).collect();
    let ops = state
        .menu_item_ops_repo()
        .fetch_many(&variant_ids)
        .await
        .unwrap_or_default();
    let ops_by_variant: std::collections::HashMap<Uuid, _> =
        ops.into_iter().map(|o| (o.variant_id, o)).collect();

    let out: Vec<serde_json::Value> = variants
        .into_iter()
        .map(|v| {
            let mut value = serde_json::to_value(&v).unwrap_or(serde_json::Value::Null);
            if let Some(obj) = value.as_object_mut() {
                if let Some(ops) = ops_by_variant.get(&v.id) {
                    obj.insert("sold_out".into(), serde_json::Value::Bool(ops.sold_out));
                    obj.insert(
                        "sold_out_until".into(),
                        ops.sold_out_until.map_or(serde_json::Value::Null, |t| {
                            serde_json::Value::String(t.to_rfc3339())
                        }),
                    );
                } else {
                    obj.insert("sold_out".into(), serde_json::Value::Bool(false));
                    obj.insert("sold_out_until".into(), serde_json::Value::Null);
                }
            }
            value
        })
        .collect();

    Ok(Json(ApiResponse::ok(out)))
}

#[derive(Debug, serde::Deserialize)]
pub struct BatchVariantsQuery {
    /// Comma-separated product UUIDs.
    pub ids: String,
}

pub async fn delete_variant(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.product_repo();
    let deleted = repo.delete_variant(id).await.map_err(|e| {
        if e.to_string().contains("foreign key") || e.to_string().contains("violates") {
            CoreError::Conflict(
                "Cannot delete this variant — it has batches, orders, or subscriptions referencing it."
                    .into(),
            )
        } else {
            CoreError::Internal(e.into())
        }
    })?;
    if !deleted {
        return Err(CoreError::NotFound("Variant not found".into()));
    }

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;

    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

pub async fn toggle_variant_active(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.product_repo();
    let toggled = repo.toggle_variant_active(id).await?;
    if !toggled {
        return Err(CoreError::NotFound("Variant not found".into()));
    }

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;

    // Query the new is_active state directly.
    let is_active: Option<bool> =
        sqlx::query_scalar("SELECT is_active FROM product_variants WHERE id = $1")
            .bind(id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "toggled": true,
        "is_active": is_active.unwrap_or(true),
    }))))
}

#[derive(Debug, Deserialize)]
pub struct CreateVariantRequest {
    pub name: String,
    pub sku: String,
    pub price: Decimal,
    pub stock: i32,
    pub mass: Option<i16>,
    /// Original ("was") price shown struck-through when on sale.
    pub compare_at_price: Option<Decimal>,
    /// Photo URL (shown on the menu card).
    #[serde(default)]
    pub image_url: Option<String>,
    /// Dietary flags for menu badges.
    #[serde(default)]
    pub is_vegetarian: Option<bool>,
    #[serde(default)]
    pub is_vegan: Option<bool>,
    #[serde(default)]
    pub is_halal: Option<bool>,
    #[serde(default)]
    pub is_gluten_free: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateVariantRequest {
    pub name: Option<String>,
    pub sku: Option<String>,
    pub price: Option<Decimal>,
    pub stock: Option<i32>,
    pub is_active: Option<bool>,
    pub mass: Option<i16>,
    pub image_url: Option<String>,
    /// Original ("was") price shown struck-through when on sale.
    /// `null` keeps the existing value; send an empty string to clear.
    pub compare_at_price: Option<Decimal>,
    /// Dietary flags (`null` keeps existing).
    pub is_vegetarian: Option<bool>,
    /// Dietary flags (`null` keeps existing).
    pub is_vegan: Option<bool>,
    /// Dietary flags (`null` keeps existing).
    pub is_halal: Option<bool>,
    /// Dietary flags (`null` keeps existing).
    pub is_gluten_free: Option<bool>,
    /// Allergen list (`null` keeps existing).
    pub allergens: Option<Vec<String>>,
}

// ── Variant Image Upload ─────────────────────────────────────────

/// Upload an image for a product variant.
///
/// `POST /api/v1/admin/products/{product_id}/variants/{id}/image`
pub async fn upload_variant_image(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path((_product_id, variant_id)): Path<(Uuid, Uuid)>,
    mut multipart: Multipart,
) -> Result<Json<ApiResponse<VariantRow>>, CoreError> {
    let upload_base = "uploads/variants";
    let key_prefix = format!("{upload_base}/{variant_id}");

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| CoreError::BadRequest(format!("Multipart error: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        if name != "file" {
            continue;
        }

        let data = field
            .bytes()
            .await
            .map_err(|e| CoreError::BadRequest(format!("Failed to read file: {e}")))?;

        if data.len() as u64 > MAX_FILE_SIZE {
            return Err(CoreError::BadRequest(format!(
                "File too large ({size} bytes). Maximum is {MAX_FILE_SIZE} bytes",
                size = data.len()
            )));
        }

        validate_upload(&data)?;

        let file_id = Uuid::new_v4();

        write_variants(state.product_storage().as_ref(), &key_prefix, file_id, data).await?;

        let url = format!("/{upload_base}/{variant_id}/{file_id}_large.webp");
        let repo = state.product_repo();
        let variant = repo
            .update_variant(
                variant_id,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&url),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await?;

        // Variant image changes feed `display_image` on every public listing.
        let cache = state.cache();
        cache.invalidate("products:list:*").await;
        cache.invalidate("products:popular").await;
        cache.invalidate("products:slug:*").await;
        cache.invalidate("products:full:*").await;

        return Ok(Json(ApiResponse::ok(variant)));
    }

    Err(CoreError::BadRequest("No file uploaded".into()))
}

// ── Rankings V2 (drag-and-drop) ───────────────────────────────────

/// `GET /api/v1/admin/products/rankings` — list all products for rankings page.
///
/// Returns products sorted by `popularity_rank ASC NULLS LAST, name ASC`.
/// Products with `popularity_rank = NULL` are unranked (right panel).
pub async fn list_rankings(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<RankingProductRow>>>, CoreError> {
    let repo = state.product_repo();
    let products = repo.list_for_rankings().await?;
    Ok(Json(ApiResponse::ok(products)))
}

/// Request body for `set_rankings`.
#[derive(Debug, Deserialize)]
pub struct SetRankingsRequest {
    /// Ordered list of product IDs. Rank 1 = first element, rank N = last.
    pub ranked_ids: Vec<Uuid>,
}

/// `POST /api/v1/admin/products/rankings` — set product rankings from drag-and-drop order.
///
/// Products in `ranked_ids` get ranks 1..N.
/// Products NOT in the list get `popularity_rank = NULL`.
pub async fn set_rankings(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<SetRankingsRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.product_repo();
    repo.set_rankings(&body.ranked_ids).await?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "ranked_count": body.ranked_ids.len(),
    }))))
}

pub async fn delete_variant_image(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(variant_id): Path<Uuid>,
) -> Result<Json<ApiResponse<VariantRow>>, CoreError> {
    let repo = state.product_repo();
    let result = repo.clear_variant_image(variant_id).await?;

    let row = result.ok_or_else(|| CoreError::NotFound("Variant not found".into()))?;

    let cache = state.cache();
    cache.invalidate("products:list:*").await;
    cache.invalidate("products:popular").await;
    cache.invalidate("products:slug:*").await;
    cache.invalidate("products:full:*").await;

    Ok(Json(ApiResponse::ok(row)))
}

#[derive(Debug, Deserialize)]
pub struct CreateExtra {
    pub name: String,
    pub price: Decimal,
    #[serde(default)]
    pub sort: i32,
}

/// `GET /admin/products/{id}/extras` — extras catalog for a product.
pub async fn list_extras(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let rows = state
        .product_repo()
        .list_extras_for_product(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let extras: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(id, name, price, sort, is_active)| {
            serde_json::json!({"id": id, "name": name, "price": price, "sort": sort, "is_active": is_active})
        })
        .collect();
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "extras": extras }),
    )))
}

/// `POST /admin/products/{id}/extras` — add an extra to the product.
pub async fn create_extra(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateExtra>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.price < Decimal::ZERO {
        return Err(CoreError::BadRequest("price must be >= 0".into()));
    }
    let extra_id = state
        .product_repo()
        .create_extra(id, body.name.trim(), body.price, body.sort)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": extra_id,
        "name": body.name.trim(),
        "price": body.price,
        "sort": body.sort,
    }))))
}

/// `DELETE /admin/extras/{id}` — deactivate an extra (history preserved).
pub async fn deactivate_extra(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let deactivated = state
        .product_repo()
        .deactivate_extra(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !deactivated {
        return Err(CoreError::NotFound(
            "Extra not found or already inactive".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}

// ── Modifier groups (Wave E1: structured customize groups) ──────────

#[derive(Debug, Deserialize)]
pub struct CreateModifierGroup {
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub min_select: i32,
    /// 0 = unlimited.
    #[serde(default)]
    pub max_select: i32,
    #[serde(default)]
    pub sort: i32,
}

#[derive(Debug, Deserialize)]
pub struct UpdateModifierGroup {
    pub name: String,
    pub required: bool,
    pub min_select: i32,
    pub max_select: i32,
    pub sort: i32,
    pub is_active: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateModifierOption {
    pub name: String,
    #[serde(default)]
    pub price_delta: Decimal,
    #[serde(default)]
    pub sort: i32,
}

#[derive(Debug, Deserialize)]
pub struct UpdateModifierOption {
    pub name: String,
    pub price_delta: Decimal,
    pub sort: i32,
    pub is_active: bool,
}

/// `GET /admin/products/{id}/modifier-groups` — groups (with options)
/// for a product, active first.
pub async fn list_modifier_groups(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let groups = state
        .product_repo()
        .list_modifier_groups_for_product(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "modifier_groups": groups }),
    )))
}

/// `POST /admin/products/{id}/modifier-groups` — create a group.
pub async fn create_modifier_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateModifierGroup>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.min_select < 0 || body.max_select < 0 {
        return Err(CoreError::BadRequest(
            "min_select and max_select must be >= 0".into(),
        ));
    }
    let group_id = state
        .product_repo()
        .create_modifier_group(
            id,
            body.name.trim(),
            body.required,
            body.min_select,
            body.max_select,
            body.sort,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": group_id,
        "name": body.name.trim(),
        "required": body.required,
        "min_select": body.min_select,
        "max_select": body.max_select,
        "sort": body.sort,
    }))))
}

/// `PATCH /admin/modifier-groups/{id}` — update a group.
pub async fn update_modifier_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateModifierGroup>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    let update = ecom_db::repositories::product_repo::ModifierGroupUpdate {
        name: body.name.trim().to_string(),
        required: body.required,
        min_select: body.min_select,
        max_select: body.max_select,
        sort: body.sort,
        is_active: body.is_active,
    };
    let updated = state
        .product_repo()
        .update_modifier_group(id, &update)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !updated {
        return Err(CoreError::NotFound("Modifier group not found".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "updated": true }),
    )))
}

/// `POST /admin/modifier-groups/{id}/options` — create an option.
pub async fn create_modifier_option(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateModifierOption>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.price_delta < Decimal::ZERO {
        return Err(CoreError::BadRequest("price_delta must be >= 0".into()));
    }
    let option_id = state
        .product_repo()
        .create_modifier_option(id, body.name.trim(), body.price_delta, body.sort)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": option_id,
        "name": body.name.trim(),
        "price_delta": body.price_delta,
        "sort": body.sort,
    }))))
}

/// `PATCH /admin/modifier-options/{id}` — update an option.
pub async fn update_modifier_option(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateModifierOption>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.price_delta < Decimal::ZERO {
        return Err(CoreError::BadRequest("price_delta must be >= 0".into()));
    }
    let updated = state
        .product_repo()
        .update_modifier_option(
            id,
            body.name.trim(),
            body.price_delta,
            body.sort,
            body.is_active,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !updated {
        return Err(CoreError::NotFound("Modifier option not found".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "updated": true }),
    )))
}

/// `DELETE /admin/modifier-groups/{id}` — deactivate a group (history
/// preserved; options stay but the group leaves the menu surface).
pub async fn deactivate_modifier_group(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let result = state
        .product_repo()
        .deactivate_modifier_group(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !result {
        return Err(CoreError::NotFound(
            "Modifier group not found or already inactive".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}

/// `DELETE /admin/modifier-options/{id}` — deactivate an option.
pub async fn deactivate_modifier_option(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let result = state
        .product_repo()
        .deactivate_modifier_option(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !result {
        return Err(CoreError::NotFound(
            "Modifier option not found or already inactive".into(),
        ));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}
