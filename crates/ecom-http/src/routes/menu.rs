//! Food-ops menu endpoints: availability, prep quotes, and 86'ing.
//!
//! Every handler is gated on `features.food_ops` — commerce brands get
//! a clean 404 for the whole surface (route-level gating via the
//! handler, matching the `payment_guard` runtime-gate pattern).

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use serde::Deserialize;
use uuid::Uuid;

use crate::state::AppState;

/// Venue-local UTC offset for daypart evaluation. Fixed UK pilot
/// Buffer added to the max item prep time for handoff/packing.
const HANDOFF_BUFFER_MINUTES: i32 = 2;

fn require_food_ops(state: &AppState) -> Result<(), CoreError> {
    if state.brand_config().features.food_ops {
        Ok(())
    } else {
        Err(CoreError::NotFound(
            "menu endpoints require the food_ops feature".into(),
        ))
    }
}

/// Query params for availability lookups.
#[derive(Debug, Deserialize)]
pub struct AvailabilityParams {
    /// Comma-separated variant ids.
    variant_ids: String,
}

/// Availability entry per variant.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct AvailabilityEntry {
    /// The variant.
    pub variant_id: Uuid,
    /// Availability verdict.
    pub availability: ecom_db::repositories::menu_item_ops_repo::Availability,
    /// Prep minutes (quotes).
    pub prep_minutes: i32,
}

/// `GET /api/v1/menu/availability?variant_ids=a,b,c` — current
/// availability + prep time for a basket/menu render.
#[utoipa::path(
    get,
    path = "/api/v1/menu/availability",
    tag = "menu",
    params(
        ("variant_ids" = String, Query, description = "Comma-separated variant UUIDs"),
    ),
    responses(
        (status = 200, description = "Per-variant availability and prep minutes",
         body = ApiResponse<Vec<AvailabilityEntry>>),
        (status = 404, description = "food_ops feature not enabled"),
    )
)]
pub async fn availability(
    State(state): State<AppState>,
    Query(params): Query<AvailabilityParams>,
) -> Result<Json<ApiResponse<Vec<AvailabilityEntry>>>, CoreError> {
    require_food_ops(&state)?;

    let ids: Vec<Uuid> = params
        .variant_ids
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if ids.is_empty() {
        return Err(CoreError::BadRequest(
            "variant_ids must contain at least one UUID".into(),
        ));
    }

    let repo = state.menu_item_ops_repo();
    let rows = repo.fetch_many(&ids).await?;
    let now = chrono::Utc::now();
    let (local_time, weekday) =
        ecom_db::repositories::menu_item_ops_repo::MenuItemOpsRow::local_clock(
            now,
            ecom_core::tenancy::local_utc_offset_hours(),
        );

    let entries: Vec<AvailabilityEntry> = ids
        .iter()
        .map(|id| {
            rows.iter().find(|r| r.variant_id == *id).map_or(
                // No ops row = kitchen defaults: available, 15-min prep.
                AvailabilityEntry {
                    variant_id: *id,
                    availability:
                        ecom_db::repositories::menu_item_ops_repo::Availability::Available,
                    prep_minutes: 15,
                },
                |row| AvailabilityEntry {
                    variant_id: *id,
                    availability: row.availability(now, local_time, weekday),
                    prep_minutes: row.prep_minutes,
                },
            )
        })
        .collect();

    Ok(Json(ApiResponse::ok(entries)))
}

/// Basket item for a prep quote.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct QuoteItem {
    /// Variant id.
    pub variant_id: Uuid,
    /// Quantity (affects stock checks later; prep is per-item max).
    #[serde(default = "default_quantity")]
    #[allow(dead_code)] // read by the upcoming stock-aware quote
    pub quantity: i32,
}

const fn default_quantity() -> i32 {
    1
}

/// POST /api/v1/menu/prep-quote — kitchen lead time for a basket.
///
/// Quote = max prep across items + 2-min handoff buffer; sold-out or
/// out-of-daypart items make the quote an error (the client should
/// re-fetch availability, not order them).
#[utoipa::path(
    post,
    path = "/api/v1/menu/prep-quote",
    tag = "menu",
    request_body = Vec<QuoteItem>,
    responses(
        (status = 200, description = "Estimated prep time in minutes",
         body = ApiResponse<PrepQuote>),
        (status = 404, description = "food_ops feature not enabled"),
        (status = 409, description = "Basket contains unavailable items"),
    )
)]
pub async fn prep_quote(
    State(state): State<AppState>,
    Json(items): Json<Vec<QuoteItem>>,
) -> Result<Json<ApiResponse<PrepQuote>>, CoreError> {
    require_food_ops(&state)?;
    if items.is_empty() {
        return Err(CoreError::BadRequest("items must not be empty".into()));
    }

    let repo = state.menu_item_ops_repo();
    let ids: Vec<Uuid> = items.iter().map(|i| i.variant_id).collect();
    let rows = repo.fetch_many(&ids).await?;
    let now = chrono::Utc::now();
    let (local_time, weekday) =
        ecom_db::repositories::menu_item_ops_repo::MenuItemOpsRow::local_clock(
            now,
            ecom_core::tenancy::local_utc_offset_hours(),
        );

    let mut unavailable = Vec::new();
    let mut max_prep = 0i32;
    for item in &items {
        let Some(row) = rows.iter().find(|r| r.variant_id == item.variant_id) else {
            max_prep = max_prep.max(15);
            continue;
        };
        match row.availability(now, local_time, weekday) {
            ecom_db::repositories::menu_item_ops_repo::Availability::Available => {
                max_prep = max_prep.max(row.prep_minutes);
            }
            verdict => {
                unavailable.push(serde_json::json!({
                    "variant_id": item.variant_id.to_string(),
                    "availability": verdict,
                }));
            }
        }
    }
    if !unavailable.is_empty() {
        return Err(CoreError::Conflict(format!(
            "basket contains unavailable items: {unavailable:?}"
        )));
    }

    Ok(Json(ApiResponse::ok(PrepQuote {
        prep_minutes: max_prep.saturating_add(HANDOFF_BUFFER_MINUTES),
    })))
}

/// Prep quote response.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct PrepQuote {
    /// Estimated minutes until collection.
    pub prep_minutes: i32,
}

/// Vendor-staff ownership gate for a variant: `Some(vendor)` tokens may only
/// touch variants whose product belongs to their vendor.
async fn assert_vendor_variant(
    pool: &sqlx::PgPool,
    vendor: Option<uuid::Uuid>,
    variant_id: Uuid,
) -> Result<(), CoreError> {
    let Some(v) = vendor else {
        return Ok(()); // full admin
    };
    let owned: Option<(bool,)> = sqlx::query_as(
        "SELECT (p.vendor_id = $1) FROM product_variants pv JOIN products p ON p.id = pv.product_id WHERE pv.id = $2",
    )
    .bind(v)
    .bind(variant_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    match owned {
        Some((true,)) => Ok(()),
        _ => Err(CoreError::NotFound("Variant not found".into())),
    }
}

/// Admin: 86 an item (auto-revive at `until` when provided).
pub async fn mark_sold_out(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Path(variant_id): Path<Uuid>,
    Json(body): Json<SoldOutRequest>,
) -> Result<Json<ApiResponse<()>>, CoreError> {
    require_food_ops(&state)?;
    assert_vendor_variant(state.pool(), auth.0, variant_id).await?;
    let repo = state.menu_item_ops_repo();
    repo.mark_sold_out(variant_id, body.until)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(())))
}

/// Admin: bulk 86 multiple items (ingredient shortage, closing time).
pub async fn bulk_sold_out(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Json(body): Json<BulkSoldOutRequest>,
) -> Result<Json<ApiResponse<usize>>, CoreError> {
    require_food_ops(&state)?;
    let repo = state.menu_item_ops_repo();
    let mut count = 0;
    for variant_id in &body.variant_ids {
        if assert_vendor_variant(state.pool(), auth.0, *variant_id)
            .await
            .is_ok()
            && repo.mark_sold_out(*variant_id, body.until).await.is_ok()
        {
            count += 1;
        }
    }
    Ok(Json(ApiResponse::ok(count)))
}

#[derive(Debug, Deserialize)]
pub struct BulkSoldOutRequest {
    pub variant_ids: Vec<Uuid>,
    pub until: Option<chrono::DateTime<chrono::Utc>>,
}

/// Sold-out request body.
#[derive(Debug, Deserialize)]
pub struct SoldOutRequest {
    /// Optional auto-revival deadline.
    pub until: Option<chrono::DateTime<chrono::Utc>>,
}

/// Admin: revive an 86'd item.
pub async fn revive(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Path(variant_id): Path<Uuid>,
) -> Result<Json<ApiResponse<()>>, CoreError> {
    require_food_ops(&state)?;
    assert_vendor_variant(state.pool(), auth.0, variant_id).await?;
    let repo = state.menu_item_ops_repo();
    repo.revive(variant_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(())))
}

/// Kitchen: live stock levels for my vendor (read-only).
///
/// Per active variant: configured stock plus remaining across unexpired
/// active batches, ascending by remaining so the scarcest items surface
/// first. Low-stock thresholds are a board-side concern (see `KitchenBoard`
/// `LOW_FLOOR`). Vendor comes from the token — never a query param.
pub async fn kitchen_stock(
    auth: crate::middleware::auth::RequireVendorStaff,
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, CoreError> {
    let vendor: Uuid = auth
        .0
        .vendor_id
        .ok_or_else(|| CoreError::Forbidden("No vendor assigned to this account".into()))?;
    let rows: Vec<(Uuid, String, String, i32, i64)> = sqlx::query_as(
        r"SELECT v.id, v.name, p.name,
                 v.stock,
                 COALESCE(
                     (SELECT SUM(b.remaining_quantity) FROM batches b
                       WHERE b.product_variant_id = v.id
                         AND b.status = 'active'
                         AND (b.expiry_date IS NULL OR b.expiry_date > CURRENT_DATE)),
                     0
                 )
            FROM product_variants v
            JOIN products p ON p.id = v.product_id
           WHERE p.vendor_id = $1
             AND p.is_active = true
             AND v.is_active = true
           ORDER BY 5 ASC, p.name ASC, v.name ASC
           LIMIT 2000",
    )
    .bind(vendor)
    .fetch_all(state.pool())
    .await?;
    let out: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(id, variant, product, stock, remaining)| {
            serde_json::json!({
                "variant_id": id,
                "variant_name": variant,
                "product_name": product,
                "stock": stock,
                "remaining": remaining,
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(out)))
}

/// Admin: set prep time + daypart window.
pub async fn set_ops(
    auth: crate::middleware::auth::VendorScope,
    State(state): State<AppState>,
    Path(variant_id): Path<Uuid>,
    Json(body): Json<SetOpsRequest>,
) -> Result<Json<ApiResponse<()>>, CoreError> {
    require_food_ops(&state)?;
    assert_vendor_variant(state.pool(), auth.0, variant_id).await?;
    let repo = state.menu_item_ops_repo();
    repo.set_ops(
        variant_id,
        body.prep_minutes,
        body.daypart_start,
        body.daypart_end,
        body.days,
    )
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(())))
}

/// Set-ops request body.
#[derive(Debug, Deserialize)]
pub struct SetOpsRequest {
    /// Prep minutes (0..=240).
    pub prep_minutes: i32,
    /// Daypart start (HH:MM venue-local); omitted = no bound.
    pub daypart_start: Option<chrono::NaiveTime>,
    /// Daypart end; omitted = no bound.
    pub daypart_end: Option<chrono::NaiveTime>,
    /// ISO weekdays (1=Mon..7=Sun); empty = daily.
    #[serde(default)]
    pub days: Vec<i32>,
}
