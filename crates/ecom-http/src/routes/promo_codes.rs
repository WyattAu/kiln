//! Promo-code / coupon routes.
//!
//! Public:
//! - `POST /api/v1/orders/validate-promo` — validate a code against a cart.
//!
//! Admin (require admin/manager):
//! - `GET    /api/v1/admin/promo-codes` — list (paginated, filter by active).
//! - `POST   /api/v1/admin/promo-codes` — create.
//! - `GET    /api/v1/admin/promo-codes/{id}` — detail with usage stats.
//! - `PATCH  /api/v1/admin/promo-codes/{id}` — update.
//! - `DELETE /api/v1/admin/promo-codes/{id}` — deactivate.

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::promo_repo::{
    CreatePromoCode, PromoCodeRow, PromoValidation, UpdatePromoCode, validate_promo,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// Allowed discount types.
const VALID_DISCOUNT_TYPES: &[&str] = &["percentage", "fixed_amount", "free_shipping", "free_gift"];

/// Ensure `free_gift` promo codes have a non-empty `target_sku`.
fn validate_free_gift_target_sku(
    discount_type: &str,
    target_sku: Option<&str>,
) -> Result<(), CoreError> {
    if discount_type == "free_gift" && target_sku.unwrap_or("").trim().is_empty() {
        return Err(CoreError::BadRequest(
            "target_sku is required for free_gift promos".into(),
        ));
    }
    Ok(())
}

// ── Public validation ───────────────────────────────────────────────

/// A single cart item submitted for promo validation.
#[derive(Debug, Deserialize)]
pub struct ValidatePromoItem {
    pub variant_id: String,
}

/// Request body for `POST /api/v1/orders/validate-promo`.
#[derive(Debug, Deserialize)]
pub struct ValidatePromoRequest {
    pub code: String,
    pub subtotal: Decimal,
    pub shipping_cost: Decimal,
    pub email: String,
    #[serde(default)]
    pub items: Vec<ValidatePromoItem>,
}

/// Response body for `POST /api/v1/orders/validate-promo`.
#[derive(Debug, Serialize)]
pub struct PromoValidationResponse {
    pub valid: bool,
    pub error: Option<String>,
    pub discount_amount: Decimal,
    pub free_shipping: bool,
    pub new_total: Decimal,
    pub error_code: Option<String>,
    pub gift_product_name: Option<String>,
    pub gift_variant_name: Option<String>,
    pub gift_sku: Option<String>,
    pub gift_variant_id: Option<Uuid>,
    pub gift_price: Option<Decimal>,
}

/// POST /api/v1/orders/validate-promo — validate a promo code against a cart.
pub async fn validate_promo_code(
    State(state): State<AppState>,
    Json(body): Json<ValidatePromoRequest>,
) -> Result<Json<ApiResponse<PromoValidationResponse>>, CoreError> {
    if body.code.trim().is_empty() {
        return Err(CoreError::BadRequest("code is required".into()));
    }
    if body.subtotal < Decimal::ZERO || body.shipping_cost < Decimal::ZERO {
        return Err(CoreError::BadRequest(
            "subtotal and shipping_cost must be non-negative".into(),
        ));
    }

    let repo = state.promo_repo();
    let code = repo.find_by_code(&body.code).await?;

    let Some(code_row) = code else {
        return Ok(Json(ApiResponse::ok(PromoValidationResponse {
            valid: false,
            error: Some("Promo code not found".into()),
            discount_amount: Decimal::ZERO,
            free_shipping: false,
            new_total: body.subtotal + body.shipping_cost,
            error_code: None,
            gift_product_name: None,
            gift_variant_name: None,
            gift_sku: None,
            gift_variant_id: None,
            gift_price: None,
        })));
    };

    let total_uses = repo.count_uses(code_row.id).await?;
    let customer_uses = repo.count_uses_by_email(code_row.id, &body.email).await?;

    // Resolve cart items to DB variants so we can validate free_gift promos
    // by SKU and compute the discount from the authoritative DB price.
    let (target_sku_price, gift_names) = if code_row.discount_type == "free_gift" {
        resolve_free_gift_target(&state, &code_row, &body.items).await?
    } else {
        (None, None)
    };

    let result: PromoValidation = validate_promo(
        &code_row,
        body.subtotal,
        body.shipping_cost,
        total_uses,
        customer_uses,
        None,
        target_sku_price,
        gift_names,
    );

    let effective_shipping = if result.free_shipping {
        Decimal::ZERO
    } else {
        body.shipping_cost
    };
    let new_total = (body.subtotal - result.discount_amount) + effective_shipping;

    Ok(Json(ApiResponse::ok(PromoValidationResponse {
        valid: result.valid,
        error: result.error,
        discount_amount: result.discount_amount,
        free_shipping: result.free_shipping,
        new_total,
        error_code: result.error_code,
        gift_product_name: result.gift_product_name,
        gift_variant_name: result.gift_variant_name,
        gift_sku: result.gift_sku,
        gift_variant_id: result.gift_variant_id,
        gift_price: result.gift_price,
    })))
}

/// Resolve the target SKU for a `free_gift` promo from the submitted cart items.
///
/// Returns `Some(price)` and human-readable names plus the variant ID and
/// unit price when the target item is present in the cart, otherwise returns
/// `None` for the price plus the names/ID/price needed for the error message / CTA.
async fn resolve_free_gift_target(
    state: &AppState,
    code: &PromoCodeRow,
    items: &[ValidatePromoItem],
) -> Result<
    (
        Option<Decimal>,
        Option<(String, String, String, Uuid, Decimal)>,
    ),
    CoreError,
> {
    let target_sku = code.target_sku.as_deref().ok_or_else(|| {
        CoreError::Internal(anyhow::anyhow!("free_gift promo is missing target_sku"))
    })?;

    let variant_ids: Vec<uuid::Uuid> = items
        .iter()
        .filter_map(|i| uuid::Uuid::parse_str(&i.variant_id).ok())
        .collect();

    let variants = state
        .product_repo()
        .fetch_variants_active_by_ids(&variant_ids)
        .await?;

    let found = variants.iter().find(|v| v.sku == target_sku).map(|v| {
        (
            v.price,
            v.product_name.clone(),
            v.name.clone(),
            v.sku.clone(),
            v.id,
            v.price,
        )
    });

    Ok(
        if let Some((price, product_name, variant_name, sku, variant_id, unit_price)) = found {
            (
                Some(price),
                Some((product_name, variant_name, sku, variant_id, unit_price)),
            )
        } else {
            // Fallback: look up the target variant directly so we can still
            // return product/variant names and price in the error message.
            let target = state.product_repo().find_variant_by_sku(target_sku).await?;
            if let Some(v) = target {
                (None, Some((v.product_name, v.name, v.sku, v.id, v.price)))
            } else {
                (None, None)
            }
        },
    )
}

// ── Admin: list ─────────────────────────────────────────────────────

/// Query params for the admin promo-code list.
#[derive(Debug, Deserialize)]
pub struct ListPromoParams {
    pub active: Option<bool>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

/// GET /api/v1/admin/promo-codes — list promo codes.
pub async fn list_promo_codes(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<ListPromoParams>,
) -> Result<Json<PaginatedResponse<PromoCodeRow>>, CoreError> {
    let repo = state.promo_repo();
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let limit = i64::from(params.per_page.unwrap_or(20).clamp(1, 100));

    let (rows, total) = if matches!(params.active, Some(true)) {
        repo.list_active(page, limit).await?
    } else {
        repo.list_all(page, limit).await?
    };

    let pagination = PaginationParams {
        page: Some(u32::try_from(page).unwrap_or(1)),
        per_page: Some(u32::try_from(limit).unwrap_or(20)),
    };
    Ok(Json(PaginatedResponse::new(
        rows,
        u64::try_from(total).unwrap_or(0),
        &pagination,
    )))
}

// ── Admin: create ───────────────────────────────────────────────────

/// POST /api/v1/admin/promo-codes — create a promo code.
pub async fn create_promo_code(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(mut body): Json<CreatePromoCode>,
) -> Result<Json<ApiResponse<PromoCodeRow>>, CoreError> {
    body.code = body.code.trim().to_uppercase();
    if body.code.is_empty() {
        return Err(CoreError::BadRequest("code is required".into()));
    }
    if !VALID_DISCOUNT_TYPES.contains(&body.discount_type.as_str()) {
        return Err(CoreError::BadRequest(format!(
            "Invalid discount_type. Must be one of: {}",
            VALID_DISCOUNT_TYPES.join(", ")
        )));
    }
    if body.discount_value < Decimal::ZERO {
        return Err(CoreError::BadRequest(
            "discount_value cannot be negative".into(),
        ));
    }
    if body.discount_type == "percentage" && body.discount_value > Decimal::new(100, 0) {
        return Err(CoreError::BadRequest(
            "percentage discount_value cannot exceed 100".into(),
        ));
    }
    validate_free_gift_target_sku(&body.discount_type, body.target_sku.as_deref())?;

    // Reject duplicate codes up front.
    if state.promo_repo().find_by_code(&body.code).await?.is_some() {
        return Err(CoreError::Conflict(format!(
            "Promo code '{}' already exists",
            body.code
        )));
    }

    let row = state.promo_repo().create(body).await?;
    tracing::info!(promo_id = %row.id, code = %row.code, "Promo code created");
    Ok(Json(ApiResponse::ok(row)))
}

// ── Admin: detail ───────────────────────────────────────────────────

/// Detail response including live usage statistics.
#[derive(Debug, Serialize)]
pub struct PromoCodeDetail {
    #[serde(flatten)]
    pub promo: PromoCodeRow,
    pub total_uses: i64,
}

/// GET /api/v1/admin/promo-codes/{id} — detail with usage stats.
pub async fn get_promo_code(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<PromoCodeDetail>>, CoreError> {
    let repo = state.promo_repo();
    let promo = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Promo code not found".into()))?;
    let total_uses = repo.count_uses(id).await?;
    Ok(Json(ApiResponse::ok(PromoCodeDetail { promo, total_uses })))
}

// ── Admin: update ───────────────────────────────────────────────────

/// PATCH /api/v1/admin/promo-codes/{id} — update fields.
pub async fn update_promo_code(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdatePromoCode>,
) -> Result<Json<ApiResponse<PromoCodeRow>>, CoreError> {
    if let Some(dtype) = body.discount_type.as_deref()
        && !VALID_DISCOUNT_TYPES.contains(&dtype)
    {
        return Err(CoreError::BadRequest(format!(
            "Invalid discount_type. Must be one of: {}",
            VALID_DISCOUNT_TYPES.join(", ")
        )));
    }
    if let Some(value) = body.discount_value
        && value < Decimal::ZERO
    {
        return Err(CoreError::BadRequest(
            "discount_value cannot be negative".into(),
        ));
    }

    let repo = state.promo_repo();
    let existing = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Promo code not found".into()))?;

    let future_type = body
        .discount_type
        .as_deref()
        .unwrap_or(&existing.discount_type);
    let future_sku = body
        .target_sku
        .as_ref()
        .map(|s| s.trim())
        .or(existing.target_sku.as_deref())
        .unwrap_or("");

    validate_free_gift_target_sku(future_type, Some(future_sku))?;

    let row = repo.update(id, body).await?;
    tracing::info!(promo_id = %id, "Promo code updated");
    Ok(Json(ApiResponse::ok(row)))
}

// ── Admin: deactivate (soft delete) ────────────────────────────────

/// DELETE /api/v1/admin/promo-codes/{id} — deactivate.
pub async fn delete_promo_code(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let deactivated = state.promo_repo().deactivate(id).await?;
    if !deactivated {
        return Err(CoreError::NotFound("Promo code not found".into()));
    }
    tracing::info!(promo_id = %id, "Promo code deactivated");
    Ok(Json(ApiResponse::ok(
        serde_json::json!({ "deactivated": true }),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_discount_types_contains_expected() {
        assert!(VALID_DISCOUNT_TYPES.contains(&"percentage"));
        assert!(VALID_DISCOUNT_TYPES.contains(&"fixed_amount"));
        assert!(VALID_DISCOUNT_TYPES.contains(&"free_shipping"));
        assert!(VALID_DISCOUNT_TYPES.contains(&"free_gift"));
        assert_eq!(VALID_DISCOUNT_TYPES.len(), 4);
    }

    #[test]
    fn free_gift_requires_target_sku() {
        assert!(validate_free_gift_target_sku("free_gift", None).is_err());
        assert!(validate_free_gift_target_sku("free_gift", Some("")).is_err());
        assert!(validate_free_gift_target_sku("free_gift", Some("   ")).is_err());
        assert!(validate_free_gift_target_sku("free_gift", Some("WATER-10ML")).is_ok());
    }

    #[test]
    fn non_free_gift_ignores_target_sku() {
        for dtype in ["percentage", "fixed_amount", "free_shipping"] {
            assert!(validate_free_gift_target_sku(dtype, None).is_ok());
            assert!(validate_free_gift_target_sku(dtype, Some("")).is_ok());
        }
    }

    #[test]
    fn validate_promo_request_deserializes_with_default_items() {
        let json = r#"{
            "code": "SAVE10",
            "subtotal": "100.00",
            "shipping_cost": "5.00",
            "email": "test@example.com"
        }"#;
        let req: ValidatePromoRequest = serde_json::from_str(json).expect("parse request");
        assert_eq!(req.code, "SAVE10");
        assert_eq!(req.subtotal, Decimal::new(10000, 2));
        assert_eq!(req.shipping_cost, Decimal::new(500, 2));
        assert_eq!(req.email, "test@example.com");
        assert!(req.items.is_empty());
    }

    #[test]
    fn validate_promo_request_deserializes_items() {
        let json = r#"{
            "code": "GIFT",
            "subtotal": "120.00",
            "shipping_cost": "0.00",
            "email": "test@example.com",
            "items": [
                { "variant_id": "11111111-1111-1111-1111-111111111111" },
                { "variant_id": "22222222-2222-2222-2222-222222222222" }
            ]
        }"#;
        let req: ValidatePromoRequest = serde_json::from_str(json).expect("parse request");
        assert_eq!(req.items.len(), 2);
        assert_eq!(
            req.items[0].variant_id,
            "11111111-1111-1111-1111-111111111111"
        );
        assert_eq!(
            req.items[1].variant_id,
            "22222222-2222-2222-2222-222222222222"
        );
    }

    #[test]
    fn promo_validation_response_serializes_correctly() {
        let response = PromoValidationResponse {
            valid: true,
            error: None,
            discount_amount: Decimal::new(1000, 2),
            free_shipping: false,
            new_total: Decimal::new(9000, 2),
            error_code: None,
            gift_product_name: Some("Peptide Blend".into()),
            gift_variant_name: Some("10mg".into()),
            gift_sku: Some("PEP-BLEND-10".into()),
            gift_variant_id: Some(Uuid::new_v4()),
            gift_price: Some(Decimal::new(999, 2)),
        };
        let json = serde_json::to_value(&response).expect("serialize response");
        assert_eq!(json["valid"], true);
        assert_eq!(json["discount_amount"], "10.00");
        assert_eq!(json["new_total"], "90.00");
        assert_eq!(json["gift_product_name"], "Peptide Blend");
    }
}
