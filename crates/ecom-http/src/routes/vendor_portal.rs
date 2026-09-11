//! Vendor portal (Wave E5): vendor-staff self-service for menus.
//!
//! Mounted under the admin zone (the structural guard lets
//! `vendor_staff`-scoped JWTs through); every handler re-derives the
//! caller's vendor from the token (`VendorScope`) and enforces row
//! ownership — a vendor can only read/patch its own dishes, variants,
//! extras, groups, hours, and prep time. Admins pass `VendorScope(None)`
//! and are treated as unscoped (portal usable for support).
//!
//! v1 scope: hours + prep, dish name/description/category/active,
//! variant price/active (+86 lives in `menu_item_ops`), extras and
//! modifier groups. Dish creation stays an onboarding/admin act.

use axum::{
    Json,
    extract::{Path, State},
};
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;
use serde::Deserialize;
use uuid::Uuid;

use crate::middleware::auth::{RequireVendorStaff, VendorScope};
use crate::state::AppState;

type Scope = (VendorScope, RequireVendorStaff);

/// Resolve the vendor this request may act on. Vendor staff must carry
/// a vendor_id; admins (scope None) must name one explicitly via path.
fn scope_vendor(scope: &Option<Uuid>, explicit: Option<Uuid>) -> Result<Uuid, CoreError> {
    match *scope {
        Some(v) => Ok(v),
        None => explicit
            .ok_or_else(|| CoreError::BadRequest("Admins must address a vendor explicitly".into())),
    }
}

/// Ensure `product_id` belongs to `vendor_id` (ownership gate for all
/// product-scoped mutations).
async fn ensure_product_owned(
    state: &AppState,
    product_id: Uuid,
    vendor_id: Uuid,
) -> Result<(), CoreError> {
    let owner: Option<(Option<Uuid>,)> =
        sqlx::query_as("SELECT vendor_id FROM products WHERE id = $1 AND is_active = true")
            .bind(product_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    match owner {
        Some((Some(v),)) if v == vendor_id => Ok(()),
        _ => Err(CoreError::Forbidden("Not your dish".into())),
    }
}

/// Ensure the variant (and its product) belongs to `vendor_id`;
/// returns the parent product id for follow-up work (display refresh).
async fn ensure_variant_owned(
    state: &AppState,
    variant_id: Uuid,
    vendor_id: Uuid,
) -> Result<Uuid, CoreError> {
    let owner: Option<(Option<Uuid>, Uuid)> = sqlx::query_as(
        "SELECT p.vendor_id, p.id FROM product_variants pv JOIN products p ON p.id = pv.product_id
          WHERE pv.id = $1",
    )
    .bind(variant_id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    match owner {
        Some((Some(v), pid)) if v == vendor_id => Ok(pid),
        _ => Err(CoreError::Forbidden("Not your dish".into())),
    }
}

/// `GET /admin/vendor/mine` — the caller's vendor row.
pub async fn my_vendor(
    State(state): State<AppState>,
    (scope, _staff): Scope,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let vendor = state
        .vendor_repo()
        .get(vid)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateMyVendor {
    #[serde(default)]
    pub hours: Option<serde_json::Value>,
    #[serde(default)]
    pub prep_minutes: Option<i32>,
}

/// `PATCH /admin/vendor/mine` — opening hours + prep time only (the
/// portal never touches commission/status/branding).
pub async fn update_my_vendor(
    State(state): State<AppState>,
    (scope, _staff): Scope,
    Json(body): Json<UpdateMyVendor>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    if let Some(prep) = body.prep_minutes
        && !(5..=180).contains(&prep)
    {
        return Err(CoreError::BadRequest("prep_minutes must be 5–180".into()));
    }
    let update = ecom_db::repositories::vendor_repo::UpdateVendor {
        name: None,
        logo_url: None,
        hero_image_url: None,
        address: None,
        hours: body.hours,
        phone: None,
        prep_minutes: body.prep_minutes,
        cuisine: None,
        tags: None,
        commission_percent: None,
        status: None,
        lat: None,
        lng: None,
    };
    let updated = state
        .vendor_repo()
        .update(vid, &update)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": updated.id,
        "hours": updated.hours,
        "prep_minutes": updated.prep_minutes,
    }))))
}

/// `GET /admin/vendor/products` — the caller's active menu with
/// variants, extras, and modifier groups attached.
pub async fn my_products(
    State(state): State<AppState>,
    (scope, _staff): Scope,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let (rows, _total) = state
        .product_repo()
        .list_active_summary_filtered(1, 200, Some(vid))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "products": rows,
    }))))
}

#[derive(Debug, Deserialize)]
pub struct UpdateMyProduct {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// `PATCH /admin/vendor/products/{id}` — editable dish fields.
pub async fn update_my_product(
    State(state): State<AppState>,
    (scope, _staff): Scope,
    Path(product_id): Path<Uuid>,
    Json(body): Json<UpdateMyProduct>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    ensure_product_owned(&state, product_id, vid).await?;
    if let Some(name) = &body.name
        && name.trim().is_empty()
    {
        return Err(CoreError::BadRequest("name cannot be empty".into()));
    }
    let update = ecom_db::repositories::product_repo::UpdateProduct {
        name: body.name,
        slug: None,
        description: body.description,
        images: None,
        is_active: body.is_active,
        popularity_rank: None,
        long_description: None,
        category: body.category,
        other_names: None,
        hidden_names: None,
        properties: None,
        min_price: None,
        purity_label: None,
        assay_constituents: None,
        hs_code: None,
        country_of_origin: None,
        vendor_id: None,
    };
    state
        .product_repo()
        .update(product_id, update)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "updated": true }),
    )))
}

#[derive(Debug, Deserialize)]
pub struct UpdateMyVariant {
    #[serde(default)]
    pub price: Option<Decimal>,
    #[serde(default)]
    pub is_active: Option<bool>,
}

/// `PATCH /admin/vendor/variants/{id}` — price + active toggle (the
/// menu's 86 switch lives in `menu_item_ops`, stock in batches).
pub async fn update_my_variant(
    State(state): State<AppState>,
    (scope, _staff): Scope,
    Path(variant_id): Path<Uuid>,
    Json(body): Json<UpdateMyVariant>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let product_id = ensure_variant_owned(&state, variant_id, vid).await?;
    if let Some(price) = body.price
        && price <= Decimal::ZERO
    {
        return Err(CoreError::BadRequest("price must be > 0".into()));
    }
    if body.price.is_none() && body.is_active.is_none() {
        return Err(CoreError::BadRequest("nothing to update".into()));
    }
    state
        .product_repo()
        .update_variant(
            variant_id,
            None,
            None,
            body.price,
            None,
            body.is_active,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if body.price.is_some() {
        state
            .product_repo()
            .recalculate_display_fields(product_id)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "updated": true }),
    )))
}

/// `GET /admin/vendor/products/{id}/extras` — own extras catalog.
pub async fn my_extras(
    State(state): State<AppState>,
    (scope, _staff): Scope,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    ensure_product_owned(&state, product_id, vid).await?;
    let rows = state
        .product_repo()
        .list_extras_for_product(product_id)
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

/// `POST /admin/vendor/products/{id}/extras` — add an extra.
pub async fn create_my_extra(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(product_id): Path<Uuid>,
    Json(body): Json<crate::routes::admin_products::CreateExtra>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    ensure_product_owned(&state, product_id, vid).await?;
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.price < Decimal::ZERO {
        return Err(CoreError::BadRequest("price must be >= 0".into()));
    }
    let extra_id = state
        .product_repo()
        .create_extra(product_id, body.name.trim(), body.price, body.sort)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "id": extra_id }))))
}

/// `DELETE /admin/vendor/extras/{id}` — deactivate an own extra.
pub async fn deactivate_my_extra(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(extra_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let owner: Option<(Uuid,)> =
        sqlx::query_as("SELECT product_id FROM product_extras WHERE id = $1")
            .bind(extra_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    let Some((product_id,)) = owner else {
        return Err(CoreError::NotFound("Extra not found".into()));
    };
    ensure_product_owned(&state, product_id, vid).await?;
    let ok = state
        .product_repo()
        .deactivate_extra(extra_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::NotFound("Extra already inactive".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}

/// `GET /admin/vendor/products/{id}/modifier-groups` — own groups.
pub async fn my_modifier_groups(
    State(state): State<AppState>,
    (scope, _staff): Scope,
    Path(product_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    ensure_product_owned(&state, product_id, vid).await?;
    let groups = state
        .product_repo()
        .list_modifier_groups_for_product(product_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "modifier_groups": groups }),
    )))
}

/// `POST /admin/vendor/products/{id}/modifier-groups` — create a group.
pub async fn create_my_modifier_group(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(product_id): Path<Uuid>,
    Json(body): Json<crate::routes::admin_products::CreateModifierGroup>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    ensure_product_owned(&state, product_id, vid).await?;
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    let group_id = state
        .product_repo()
        .create_modifier_group(
            product_id,
            body.name.trim(),
            body.required,
            body.min_select,
            body.max_select,
            body.sort,
        )
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(serde_json::json!({ "id": group_id }))))
}

/// `POST /admin/vendor/modifier-groups/{id}/options` — add an option.
pub async fn create_my_modifier_option(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(group_id): Path<Uuid>,
    Json(body): Json<crate::routes::admin_products::CreateModifierOption>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let owner: Option<(Uuid,)> =
        sqlx::query_as("SELECT product_id FROM product_modifier_groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    let Some((product_id,)) = owner else {
        return Err(CoreError::NotFound("Group not found".into()));
    };
    ensure_product_owned(&state, product_id, vid).await?;
    if body.name.trim().is_empty() {
        return Err(CoreError::BadRequest("name is required".into()));
    }
    if body.price_delta < Decimal::ZERO {
        return Err(CoreError::BadRequest("price_delta must be >= 0".into()));
    }
    let option_id = state
        .product_repo()
        .create_modifier_option(group_id, body.name.trim(), body.price_delta, body.sort)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "id": option_id }),
    )))
}

/// `DELETE /admin/vendor/modifier-groups/{id}` — deactivate an own group.
pub async fn deactivate_my_modifier_group(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(group_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let owner: Option<(Uuid,)> =
        sqlx::query_as("SELECT product_id FROM product_modifier_groups WHERE id = $1")
            .bind(group_id)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    let Some((product_id,)) = owner else {
        return Err(CoreError::NotFound("Group not found".into()));
    };
    ensure_product_owned(&state, product_id, vid).await?;
    let ok = state
        .product_repo()
        .deactivate_modifier_group(group_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::NotFound("Group already inactive".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}

/// `DELETE /admin/vendor/modifier-options/{id}` — deactivate an own option.
pub async fn deactivate_my_modifier_option(
    state: State<AppState>,
    (scope, _staff): Scope,
    Path(option_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let vid = scope_vendor(&scope.0, None)?;
    let owner: Option<(Uuid,)> = sqlx::query_as(
        "SELECT g.product_id FROM product_modifier_options o
          JOIN product_modifier_groups g ON g.id = o.group_id
          WHERE o.id = $1",
    )
    .bind(option_id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let Some((product_id,)) = owner else {
        return Err(CoreError::NotFound("Option not found".into()));
    };
    ensure_product_owned(&state, product_id, vid).await?;
    let ok = state
        .product_repo()
        .deactivate_modifier_option(option_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    if !ok {
        return Err(CoreError::NotFound("Option already inactive".into()));
    }
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}
