//! Marketplace vendor endpoints.
//!
//! Admin: full vendor CRUD. Public: active-vendor listing + by-slug
//! lookup (restaurant discovery / restaurant pages).

use axum::{
    Json,
    extract::{Path, Query, State},
};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, pagination::PaginationParams};
use ecom_db::repositories::vendor_repo::{CreateVendor, UpdateVendor};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::state::AppState;

/// `GET /api/v1/vendors` — public directory of active vendors.
pub async fn list_public(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ecom_db::repositories::vendor_repo::VendorRow>>>, CoreError> {
    let vendors = state
        .vendor_repo()
        .list(Some("active"))
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(
        vendors.into_iter().map(|s| s.vendor).collect(),
    )))
}

/// `GET /api/v1/vendors/{slug}` — public restaurant lookup.
pub async fn get_by_slug(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    let vendor = state
        .vendor_repo()
        .by_slug(&slug)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

/// `GET /api/v1/admin/vendors` — paginated list with aggregates.
pub async fn admin_list(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Query(params): Query<PaginationParams>,
) -> Result<Json<PaginatedResponse<ecom_db::repositories::vendor_repo::VendorSummary>>, CoreError> {
    let page = i64::from(params.page.unwrap_or(1).max(1));
    let per_page = i64::from(params.per_page.unwrap_or(50).clamp(1, 200));
    let (rows, total) = state
        .vendor_repo()
        .list_paginated(None, per_page, (page - 1) * per_page)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(PaginatedResponse::new(
        rows,
        u64::try_from(total).unwrap_or(0),
        &params,
    )))
}

/// `POST /api/v1/admin/vendors` — onboard a vendor.
pub async fn admin_create(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Json(body): Json<CreateVendor>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    if body.name.trim().is_empty() || body.slug.trim().is_empty() {
        return Err(CoreError::BadRequest("name and slug are required".into()));
    }
    let vendor = state
        .vendor_repo()
        .create(&body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

/// `PATCH /api/v1/admin/vendors/{id}` — patch a vendor.
pub async fn admin_update(
    State(state): State<AppState>,
    _auth: crate::middleware::auth::RequireAdminOrManager,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateVendor>,
) -> Result<Json<ApiResponse<ecom_db::repositories::vendor_repo::VendorRow>>, CoreError> {
    let vendor = state
        .vendor_repo()
        .update(id, &body)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    Ok(Json(ApiResponse::ok(vendor)))
}

// ── Vendor staff accounts ───────────────────────────────────────────

/// Vendor-staff creation payload.
#[derive(Debug, serde::Deserialize)]
pub struct CreateVendorStaff {
    pub email: String,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
}

/// `POST /api/v1/admin/vendors/{id}/staff` — create a vendor-staff login.
///
/// Admin-only. Generates a 16-char temp password (shown ONCE in the
/// response; only the argon2 hash is stored). The staff user is bound to
/// the vendor: order/menu surfaces scope to it server-side.
pub async fn create_vendor_staff(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateVendorStaff>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use rand::Rng;
    // Generate the temp password up front: `ThreadRng` is not `Send` and
    // must not live across the awaits below.
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";
    let temp_password: String = {
        let mut rng = rand::rng();
        (0..16)
            .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
            .collect()
    };
    let email = body.email.trim().to_lowercase();
    if email.is_empty() || !email.contains('@') {
        return Err(CoreError::BadRequest("valid email required".into()));
    }
    // Vendor must exist.
    let vendor = state
        .vendor_repo()
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;

    let hash = ecom_auth::hash_password(&temp_password)?;

    let user = state
        .user_repo()
        .create_vendor_staff(
            &email,
            &hash,
            id,
            body.first_name.as_deref().unwrap_or(""),
            body.last_name.as_deref().unwrap_or(""),
        )
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                CoreError::Conflict("Email already registered".into())
            }
            _ => CoreError::Internal(e.into()),
        })?;

    tracing::info!(vendor = %vendor.slug, user_id = %user.id, "vendor staff account created");

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "user_id": user.id.to_string(),
        "email": user.email,
        "role": user.role,
        "vendor_id": id.to_string(),
        "temp_password": temp_password,
        "note": "Store this password now — it is not retrievable later. Staff must enroll TOTP at first login.",
    }))))
}

/// `POST /api/v1/admin/vendors/staff/{user_id}/reset-password` — rotate a
/// staff password remotely (lost phone, forgotten temp password, suspected
/// compromise). Admin-only. Generates a fresh 16-char temp password shown
/// ONCE; the old password stops working immediately. The user's MFA
/// factors are untouched.
pub async fn reset_staff_password(
    _auth: crate::middleware::auth::RequireAdmin,
    State(state): State<AppState>,
    Path(user_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789";
    let temp_password: String = {
        let mut rng = rand::rng();
        (0..16)
            .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
            .collect()
    };
    let user = state
        .user_repo()
        .find_by_id(user_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| CoreError::NotFound("User not found".into()))?;
    if user.role != "vendor_staff" && user.role != "rider" {
        return Err(CoreError::BadRequest(
            "password reset is for vendor staff and rider accounts only".into(),
        ));
    }
    let hash = ecom_auth::hash_password(&temp_password)?;
    state
        .user_repo()
        .update_password(user_id, &hash)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    tracing::info!(user_id = %user_id, "staff password rotated by admin");
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "user_id": user_id.to_string(),
        "email": user.email,
        "temp_password": temp_password,
        "note": "Store this password now — it is not retrievable later.",
    }))))
}

/// `GET /api/v1/vendors/{id}/slots?date=YYYY-MM-DD` — bookable
/// fulfilment windows for one local date (Wave E2). Public; the
/// checkout slot picker reads this. Empty list = closed that day.
pub async fn vendor_slots(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let date_str = params.get("date").cloned().unwrap_or_default();
    let date_local: chrono::NaiveDate = date_str
        .parse()
        .map_err(|_| CoreError::BadRequest("date must be YYYY-MM-DD".into()))?;
    let vendor = state
        .vendor_repo()
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
    let offset = i64::from(ecom_core::tenancy::local_utc_offset_hours());
    let slots = crate::services::scheduling::generate_slots(
        &vendor.hours,
        i64::from(vendor.prep_minutes),
        date_local,
        chrono::Utc::now(),
        offset,
    );
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "vendor_id": vendor.id,
        "date": date_str,
        "prep_minutes": vendor.prep_minutes,
        "slots": slots
            .iter()
            .map(|s| serde_json::json!({
                "start": s.start.to_rfc3339(),
                "end": s.end.to_rfc3339(),
            }))
            .collect::<Vec<_>>(),
    }))))
}

// ── Fulfilment options (Wave M2): all delivery forms for an address ──

/// `GET /api/v1/vendors/{id}/fulfilment-options?postcode=` — every
/// available fulfilment form for this vendor at that address, with
/// fees and ETAs. The checkout renders exactly what this returns.
#[utoipa::path(get, path = "/api/v1/vendors/{id}/fulfilment-options",
    responses((status = 200, description = "Available fulfilment forms"),
              (status = 404, description = "Vendor not found"))
)]
pub async fn vendor_fulfilment_options(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    use crate::services::geocode::geocode_postcode;
    let vendor = state
        .vendor_repo()
        .get(id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .filter(|v| v.status == "active")
        .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;

    let postcode = params.get("postcode").map(String::as_str).unwrap_or("");
    let geo = if postcode.is_empty() {
        None
    } else {
        let client = crate::http_client::build_http_client();
        geocode_postcode(&client, postcode).await
    };

    let prep = i64::from(vendor.prep_minutes);
    let collection = serde_json::json!({
        "available": true,
        "eta_minutes": prep + 5,
        "fee": 0,
    });

    // Pickup points: any active site counts as available; report the
    // nearest when the address resolved.
    let sites: Vec<(Uuid, String, Option<f64>, Option<f64>)> =
        sqlx::query_as("SELECT id, name, lat, lng FROM locker_sites WHERE status = 'active'")
            .fetch_all(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
    let nearest = geo.and_then(|(glat, glng)| {
        sites
            .iter()
            .filter_map(|(sid, name, lat, lng)| {
                lat.zip(*lng).map(|(la, lo)| {
                    (
                        (sid, name, la, lo),
                        crate::routes::orders::haversine_km(glat, glng, la, lo),
                    )
                })
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    });
    let pickup = serde_json::json!({
        "available": !sites.is_empty(),
        "fee": 0,
        "eta_minutes": prep + 35,
        "sites": sites.len(),
        "nearest": nearest.as_ref().map(|((_, name, _, _), km)| {
            serde_json::json!({"name": name, "distance_km": (km * 10.0).round() / 10.0})
        }),
    });

    // Dispatch: the geocode must fall inside an active rider zone.
    let dispatch = match geo {
        Some((lat, lng)) => {
            let zone: Option<(Uuid, String, Decimal)> = sqlx::query_as(
                r"SELECT id, name, delivery_fee FROM dispatch_zones
                  WHERE ST_Contains(area, ST_SetSRID(ST_MakePoint($1, $2), 4326)::geography)
                  ORDER BY created_at ASC LIMIT 1",
            )
            .bind(lng)
            .bind(lat)
            .fetch_optional(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
            match zone {
                Some((_, name, fee)) => serde_json::json!({
                    "available": true,
                    "zone": name,
                    "fee": fee,
                    "eta_minutes": prep + 15 + 20,
                }),
                None => serde_json::json!({"available": false, "reason": "outside delivery zones"}),
            }
        }
        None => serde_json::json!({"available": false, "reason": "postcode needed"}),
    };

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "vendor_id": vendor.id,
        "prep_minutes": vendor.prep_minutes,
        "collection": collection,
        "pickup_point": pickup,
        "dispatch": dispatch,
    }))))
}
