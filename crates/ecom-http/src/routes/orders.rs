use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use ecom_core::brand_config::{BrandConfig, ShippingConfig, rail_offered};
use ecom_core::{ApiResponse, CoreError, PaginationParams};
use ecom_db::repositories::CreateOrderInput;
use ecom_db::repositories::create_order_input::{AppliedPromo, OrderAttribution};
use ecom_db::repositories::order_repo::RecoveryRedeemOutcome;
use ecom_db::repositories::product_repo::{
    ModifierGroupSummary, ModifierOptionSummary, VariantForOrder,
};
use ecom_db::repositories::promo_repo::{
    PromoCodeRow, recovery_credit_amount, validate_promo, validate_recovery_promo,
};
use ecom_email::templates::{
    DEFAULT_ORDER_EMAIL_CURRENCY, OrderConfirmationData, OrderItemData, format_amount,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use uuid::Uuid;

use crate::middleware::auth::AuthUser;
use crate::state::AppState;

/// In-memory idempotency cache for order creation.
/// Key: idempotency key from the client. Value: (order response, creation time).
/// Entries expire after 30 minutes to prevent unbounded memory growth.
static IDEMPOTENCY_CACHE: std::sync::LazyLock<
    dashmap::DashMap<String, (String, String, std::time::Instant)>,
> = std::sync::LazyLock::new(dashmap::DashMap::new);

const IDEMPOTENCY_TTL: std::time::Duration = std::time::Duration::from_mins(30);

static IDEMPOTENCY_JANITOR: std::sync::OnceLock<()> = std::sync::OnceLock::new();

fn ensure_idempotency_janitor() {
    if cfg!(test) {
        return;
    }
    IDEMPOTENCY_JANITOR.get_or_init(|| {
        tokio::spawn(async {
            let mut interval = tokio::time::interval(std::time::Duration::from_hours(1));
            loop {
                interval.tick().await;
                IDEMPOTENCY_CACHE.retain(|_, (_, _, instant)| instant.elapsed() < IDEMPOTENCY_TTL);
            }
        });
    });
}

/// POST /api/v1/orders/validate - validate cart items against DB
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
#[utoipa::path(
    post,
    path = "/api/v1/orders/validate",
    tag = "orders",
    request_body = ValidateCartRequest,
    responses(
        (status = 200, description = "Cart valid: line items, subtotal, shipping, total, the winning automatic promotion (discount/label/free_shipping/credit_back_percent) and the next tier for nudges. Read-only - no stock reservation",
             body = ecom_core::ApiResponse<CartValidation>),
        (status = 400, description = "Validation failed (empty cart, insufficient stock)"),
        (status = 404, description = "Unknown variant"),
    )
)]
pub async fn validate_cart(
    State(state): State<AppState>,
    Json(body): Json<ValidateCartRequest>,
) -> Result<Json<ApiResponse<CartValidation>>, CoreError> {
    if body.items.is_empty() {
        return Err(CoreError::BadRequest("Cart is empty".into()));
    }

    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let variants = state
        .product_repo()
        .fetch_variants_active_by_ids(&variant_ids)
        .await?;

    let variant_map: std::collections::HashMap<Uuid, VariantForOrder> =
        variants.into_iter().map(|v| (v.id, v)).collect();

    let mut validated_items = Vec::with_capacity(body.items.len());
    let mut subtotal = Decimal::ZERO;

    for item in &body.items {
        let variant = variant_map
            .get(&item.variant_id)
            .ok_or_else(|| CoreError::NotFound(format!("Variant {} not found", item.variant_id)))?;

        if variant.stock < item.quantity {
            return Err(CoreError::BadRequest(format!(
                "Insufficient stock for {}",
                variant_label(&variant.product_name, &variant.name)
            )));
        }

        subtotal += variant.price * Decimal::from(item.quantity);
        validated_items.push(ValidatedItem {
            variant_id: item.variant_id,
            product_name: variant.product_name.clone(),
            variant_name: variant.name.clone(),
            price: variant.price,
            quantity: item.quantity,
            in_stock: true,
        });
    }

    // Phase 3a parity: the cart quote carries the same automatic
    // promotion resolution as order creation (holiday calendar →
    // standing ladder → legacy rule) so the storefront quotes what the
    // engine will actually charge. Read-only: resolve_active_promotion
    // is pure and nothing here reserves stock.
    let auto = ecom_core::promotions::resolve_active_promotion(
        state.brand_config(),
        subtotal,
        chrono::Utc::now(),
    );
    let discount = auto.as_ref().map_or(Decimal::ZERO, |r| r.discount);
    let shipping = {
        let cfg = &state.brand_config().shipping;
        if auto.as_ref().map_or(false, |r| r.free_shipping)
            || subtotal >= Decimal::from_f64_retain(cfg.free_threshold).unwrap_or_default()
        {
            Decimal::ZERO
        } else {
            cfg.shipping_cost_for_country("GB")
        }
    };
    let total = (subtotal - discount).max(Decimal::ZERO) + shipping;

    let next_tier = auto
        .as_ref()
        .and_then(|r| r.next_tier.clone())
        .or_else(|| {
            ecom_core::promotions::ladder_next_tier(state.brand_config(), subtotal, chrono::Utc::now())
        })
        .map(|n| CartNextTier {
            label: n.label,
            discount_percent: n.discount_percent,
            remaining: Decimal::from(n.remaining_pence) / Decimal::from(100),
        });

    Ok(Json(ApiResponse::ok(CartValidation {
        valid: true,
        items: validated_items,
        subtotal,
        shipping,
        total,
        promotion: auto.map(|r| CartPromotionQuote {
            discount: r.discount,
            label: r.tier_label,
            free_shipping: r.free_shipping,
            credit_back_percent: r.credit_back_percent,
        }),
        next_tier,
    })))
}

/// POST /api/v1/orders/validate-prices - validate prices match DB
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
pub async fn validate_prices(
    State(state): State<AppState>,
    Json(body): Json<ValidatePricesRequest>,
) -> Result<Json<ApiResponse<PriceValidation>>, CoreError> {
    if body.items.is_empty() {
        return Ok(Json(ApiResponse::ok(PriceValidation {
            valid: true,
            errors: Vec::new(),
        })));
    }

    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let db_variants = state
        .product_repo()
        .fetch_variant_prices_by_ids(&variant_ids)
        .await?;

    let variant_map: std::collections::HashMap<Uuid, (Decimal, bool, bool)> = db_variants
        .into_iter()
        .map(|v| (v.id, (v.price, v.is_active, v.product_active)))
        .collect();

    let mut errors = Vec::with_capacity(body.items.len());
    let mut all_valid = true;

    for item in &body.items {
        if let Some((db_price, variant_active, product_active)) = variant_map.get(&item.variant_id)
        {
            if !variant_active || !product_active {
                all_valid = false;
                errors.push(PriceValidationError {
                    variant_id: item.variant_id,
                    message: "Variant or product is inactive".to_string(),
                });
            } else if *db_price != item.price {
                all_valid = false;
                errors.push(PriceValidationError {
                    variant_id: item.variant_id,
                    message: format!("Price mismatch: expected {}, got {}", db_price, item.price),
                });
            }
        } else {
            all_valid = false;
            errors.push(PriceValidationError {
                variant_id: item.variant_id,
                message: "Variant not found".to_string(),
            });
        }
    }

    Ok(Json(ApiResponse::ok(PriceValidation {
        valid: all_valid,
        errors,
    })))
}

/// Courier tip ceiling — £20.00.
const MAX_TIP: Decimal = Decimal::from_parts(2000, 0, 0, false, 2);

/// Order number: `<prefix>-<YYYYMMDD>-<6 random base32 chars>`. The old
/// 4-decimal-digit space collided under concurrent creation (observed as
/// 500s on the fast local stack at ~13 orders/s — birthday bound ~118
/// orders/day).
fn fresh_order_number(prefix: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    let suffix: String = (0..6)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect();
    format!("{prefix}-{}-{suffix}", now.format("%Y%m%d"))
}

/// POST /api/v1/orders - create order
///
/// OPTIMIZATION: Replaced N+1 pattern (querying each variant individually in a loop)
/// with a single batch query using `WHERE pv.id = ANY($1)`.
#[allow(clippy::too_many_lines)]
#[utoipa::path(
    post,
    path = "/api/v1/orders",
    tag = "orders",
    request_body = CreateOrderRequest,
    responses(
        (status = 200, description = "Order created (pending_payment); includes the secure              order token used for status polling and the payment flow",
             body = ecom_core::ApiResponse<OrderCreated>),
        (status = 400, description = "Validation failed (empty items, gated fulfilment method…)"),
        (status = 409, description = "Idempotency-Key conflict or stock shortfall"),
    )
)]
pub async fn create_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateOrderRequest>,
) -> Result<Json<ApiResponse<OrderCreated>>, CoreError> {
    match create_order_inner(&state, &headers, body).await {
        Ok(ok) => Ok(ok),
        Err(e) => {
            tracing::error!(error = %e, "create_order failed");
            Err(e)
        }
    }
}

/// Orderable-hours gate: when the brand configures `order_hours`
/// ("HH:MM-HH:MM", deployment-local time — licensing regimes that cap
/// trading hours), orders outside the window are rejected with a clear
/// message instead of succeeded-then-cancelled. Empty = 24/7.
fn within_order_hours(window: &str, now: chrono::DateTime<chrono::Utc>, offset_hours: i64) -> bool {
    let Some((start, end)) = window.split_once('-') else {
        return true; // unparseable/empty — fail open (24/7)
    };
    let parse_hm = |s: &str| -> Option<(u8, u8)> {
        let (h, m) = s.trim().split_once(':')?;
        Some((h.trim().parse().ok()?, m.trim().parse().ok()?))
    };
    let (Some((sh, sm)), Some((eh, em))) = (parse_hm(start), parse_hm(end)) else {
        return true;
    };
    let local_minutes = {
        use chrono::Timelike as _;
        let local = now + chrono::Duration::hours(offset_hours);
        i64::from(local.hour()) * 60 + i64::from(local.minute())
    };
    let start_minutes = i64::from(sh) * 60 + i64::from(sm);
    let end_minutes = i64::from(eh) * 60 + i64::from(em);
    if start_minutes <= end_minutes {
        local_minutes >= start_minutes && local_minutes < end_minutes
    } else {
        // Window wraps midnight (e.g. 22:00-02:00 late-night service).
        local_minutes >= start_minutes || local_minutes < end_minutes
    }
}

const FINGERPRINT_HEX: &[u8; 16] = b"0123456789abcdef";

/// Canonical durable fingerprint of an order payload: SHA-256 over the
/// *typed* re-serialization (`serde_json` of the request struct), not the
/// raw request bytes. The struct's field order is fixed, so the same
/// logical payload hashes identically no matter how the client ordered
/// its JSON keys — the canonicalization `Omni.Idempotency` asks for, at
/// the layer that survives restarts. Generic so the property tests can
/// exercise the canonicalization on small values.
fn durable_fingerprint<T: serde::Serialize>(value: &T) -> Result<String, CoreError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("order fingerprint failed: {e}")))?;
    let digest = sha2::Sha256::digest(&bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(FINGERPRINT_HEX[(byte >> 4) as usize] as char);
        out.push(FINGERPRINT_HEX[(byte & 0xf) as usize] as char);
    }
    Ok(out)
}

#[allow(clippy::too_many_lines, clippy::collapsible_if)]
async fn create_order_inner(
    state: &AppState,
    headers: &HeaderMap,
    body: CreateOrderRequest,
) -> Result<Json<ApiResponse<OrderCreated>>, CoreError> {
    let hours = &state.brand_config().features.order_hours;
    if !hours.is_empty()
        && !within_order_hours(
            hours,
            chrono::Utc::now(),
            i64::from(ecom_core::tenancy::local_utc_offset_hours()),
        )
    {
        return Err(CoreError::BadRequest(format!(
            "Orders are currently closed — ordering opens at {} (local time).              Hours may differ during licence-restricted periods.",
            hours.split('-').next().unwrap_or("").trim()
        )));
    }
    // ── Phase 0: durable idempotency (memory fast-path + DB claim) ──
    // A frontend retry can straddle a process restart/deploy; the in-memory
    // cache alone allowed DUPLICATE orders (double stock reservation,
    // double store-credit deduction). The DB claim closes that window.
    if let Some(idempotency_key) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(std::string::ToString::to_string)
    {
        // Memory fast path (same-process sequential retries) — checked
        // against the payload fingerprint like every other layer: a claim
        // that replays without comparing would silently answer a
        // DIFFERENT order with the first order's response (the `$90`
        // window Omni.Idempotency's `mismatch_rejects` exists to close).
        let fp = durable_fingerprint(&body)?;
        ensure_idempotency_janitor();
        IDEMPOTENCY_CACHE.retain(|_, (_, _, instant)| instant.elapsed() < IDEMPOTENCY_TTL);
        if let Some(entry) = IDEMPOTENCY_CACHE.get(&idempotency_key) {
            let (cached_response, cached_fp, _) = entry.value();
            if cached_fp != &fp {
                return Err(CoreError::Conflict(
                    "Idempotency-Key was already used for a different request payload".into(),
                ));
            }
            tracing::info!(
                idempotency_key = %idempotency_key,
                "create_order: idempotency hit (memory) — returning cached response"
            );
            let order_created: OrderCreated =
                serde_json::from_str(cached_response).map_err(|e| CoreError::Internal(e.into()))?;
            return Ok(Json(ApiResponse::ok(order_created)));
        }

        // Durable claim: first writer wins; concurrent/restarted retries wait
        // for the winner's response. The claim carries the fingerprint so
        // the mismatch check survives the restart that kills the
        // middleware's Redis state (cycle 7 iteration 3).
        let claimed = sqlx::query(
            "INSERT INTO order_idempotency (key, fingerprint) VALUES ($1, $2)
             ON CONFLICT (key) DO NOTHING",
        )
        .bind(&idempotency_key)
        .bind(&fp)
        .execute(state.pool())
        .await
        .map_err(|e| CoreError::Internal(anyhow::anyhow!("idempotency claim failed: {e}")))?
        .rows_affected();

        if claimed == 0 {
            // Another request owns this key: wait briefly for its response.
            for _ in 0..20 {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let (rj, stored_fp): (Option<serde_json::Value>, Option<String>) = sqlx::query_as(
                    "SELECT response_json, fingerprint FROM order_idempotency WHERE key = $1",
                )
                .bind(&idempotency_key)
                .fetch_one(state.pool())
                .await
                .map_err(|e| {
                    CoreError::Internal(anyhow::anyhow!("idempotency read failed: {e}"))
                })?;
                // Fingerprint mismatch: refuse BEFORE any replay. Legacy
                // rows (pre-1790000244, fingerprint NULL) replay unchecked
                // — fail-open for the one upgrade window, aged out by the
                // 7-day retention sweep.
                if stored_fp.as_deref().is_some_and(|stored| stored != fp) {
                    return Err(CoreError::Conflict(
                        "Idempotency-Key was already used for a different request payload".into(),
                    ));
                }
                if let Some(v) = rj
                    && !v.is_null()
                    && let Ok(order_created) = serde_json::from_value::<OrderCreated>(v.clone())
                {
                    tracing::info!(
                        idempotency_key = %idempotency_key,
                        "create_order: idempotency hit (db) — returning persisted response"
                    );
                    return Ok(Json(ApiResponse::ok(order_created)));
                }
            }
            return Err(CoreError::Conflict(
                "An order with this idempotency key is still being processed — retry in a few seconds".into(),
            ));
        }
    }
    let idempotency_claim = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(std::string::ToString::to_string);

    let result = create_order_uncached(state, headers, body).await;

    match &result {
        Ok(Json(ApiResponse {
            data: order_created,
            ..
        })) => {
            if let Some(key) = &idempotency_claim
                && let Ok(v) = serde_json::to_value(order_created)
            {
                let _ = sqlx::query(
                    "UPDATE order_idempotency SET response_json = $2 WHERE key = $1",
                )
                .bind(key)
                .bind(v)
                .execute(state.pool())
                .await
                .map_err(|e| tracing::warn!(error = %e, "Failed to persist idempotency response"));
            }
        }
        Err(_) => {
            // Creation failed — release the claim so the customer can retry.
            if let Some(key) = &idempotency_claim {
                let _ = sqlx::query("DELETE FROM order_idempotency WHERE key = $1")
                    .bind(key)
                    .execute(state.pool())
                    .await;
            }
        }
    }
    result
}

#[allow(clippy::too_many_lines)]
async fn create_order_uncached(
    state: &AppState,
    headers: &HeaderMap,
    mut body: CreateOrderRequest,
) -> Result<Json<ApiResponse<OrderCreated>>, CoreError> {
    // ── Phase 1: Validate request ────────────────────────────────
    validate_order_request(&body, state.brand_config())?;

    // Customer referral codes are also percentage promo codes, but arrive in
    // the referral field from `?ref=`. Keep affiliate codes backward compatible
    // by promoting only codes that are present in the customer-referral table.
    if body.promo_code.is_none()
        && let Some(code) = body.ref_code.as_deref()
        && ecom_db::referral::is_customer_referral_code(state.pool(), code)
            .await
            .map_err(CoreError::Internal)?
    {
        body.promo_code = Some(code.to_owned());
    }

    // ── Phase 2: Fetch & validate variants, compute subtotal ─────
    let (order_items_data, subtotal) = fetch_and_validate_variants(state, &body).await?;

    // ── Phase 2b: Derive the order's vendor (marketplace) ──────────
    // One restaurant per order: collect distinct non-null vendors across
    // the validated lines. Mixed-vendor baskets are rejected with a 400
    // (the GUI binds the cart to a restaurant and confirms on switch).
    let mut vendor_ids: Vec<uuid::Uuid> = Vec::new();
    for (variant, ..) in &order_items_data {
        if let Some(vid) = variant.vendor_id
            && !vendor_ids.contains(&vid)
        {
            vendor_ids.push(vid);
        }
    }
    let order_vendor = match vendor_ids.len() {
        0 => None,
        1 => Some(vendor_ids[0]),
        _ => {
            return Err(CoreError::BadRequest(
                "Order spans multiple restaurants — place one order per restaurant".into(),
            ));
        }
    };

    // ── Phase 2c: Validate the scheduled fire-at time (Wave E2) ───
    // `scheduled_for` must be ahead of the vendor's prep lead, inside
    // opening hours that day, and within the order-ahead horizon.
    // ASAP orders (None) skip this entirely.
    if let Some(fire_at) = body.scheduled_for {
        let Some(vendor_id) = order_vendor else {
            return Err(CoreError::BadRequest(
                "Scheduled orders need a restaurant basket".into(),
            ));
        };
        let vendor = state
            .vendor_repo()
            .get(vendor_id)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
        let offset = i64::from(ecom_core::tenancy::local_utc_offset_hours());
        crate::services::scheduling::validate_scheduled_for(
            &vendor.hours,
            i64::from(vendor.prep_minutes),
            fire_at,
            chrono::Utc::now(),
            offset,
        )
        .map_err(CoreError::BadRequest)?;
    }

    // ── Phase 3: Validate promo code (if supplied) ───────────────
    // We re-run validation against current DB usage counts so a promo
    // exhausted by another customer mid-checkout cannot be applied.
    // Failure here is a 400 (BadRequest) — distinct from internal errors.
    let country = extract_country(&body);
    let applied_promo =
        validate_and_apply_promo(state, &body, subtotal, country, &order_items_data).await?;

    // ── Phase 3a: Automatic promotion layers (codeless) ─────────────
    // Resolution priority: the holiday calendar (override), then the
    // standing ladder, then the legacy `black_friday` single rule. The
    // winning layer's tiers decide the discount, the shipping waiver, and
    // the credit-back percentage (the credit itself is granted by the
    // binary's `PaymentConfirmed` hook).
    //
    // Typed promo codes STACK multiplicatively on top (owner decision
    // 2026-11-28): 50% auto + 10% code = 55% total, never 60% additive.
    // The stored `discount_amount` is the combined saving; the promo
    // record keeps the code's own part for attribution.
    let promo_discount = applied_promo
        .as_ref()
        .map_or(Decimal::ZERO, |p| p.discount_amount);
    let auto = ecom_core::promotions::resolve_active_promotion(
        state.brand_config(),
        subtotal,
        chrono::Utc::now(),
    );
    let auto_discount = auto.as_ref().map_or(Decimal::ZERO, |r| r.discount);
    let bf_free_shipping = auto.as_ref().map_or(false, |r| r.free_shipping);
    let auto_discount = if promo_discount > Decimal::ZERO && auto_discount > Decimal::ZERO {
        ecom_core::promotions::combine_auto_with_code(subtotal, auto_discount, promo_discount)
            - promo_discount
    } else {
        auto_discount
    };

    // ── Phase 3b: Resolve fulfilment method (strategy seam) ────────
    // Absent → `shipment`, the byte-for-byte historical path for every
    // existing client. Non-shipment methods require the brand's food-ops
    // gate; a gated-out method is a 400, not a silent downgrade.
    let requested_method = body.fulfilment_method.as_deref().unwrap_or("shipment");
    let fulfilment_method = match requested_method {
        "shipment" => "shipment",
        "collection" if state.brand_config().features.food_ops => "collection",
        "locker" if state.brand_config().features.food_lockers => "locker",
        "dispatch" if state.brand_config().features.food_delivery => "dispatch",
        "vendor_delivery" if state.brand_config().features.food_ops => "vendor_delivery",
        other => {
            return Err(CoreError::BadRequest(format!(
                "fulfilment method '{other}' is not available on this store"
            )));
        }
    };

    // Locker checkout must name an active site; no shipping applies.
    let locker_site_id = if fulfilment_method == "locker" {
        let site_id = body.locker_site_id.ok_or_else(|| {
            CoreError::BadRequest("locker_site_id is required for locker fulfilment".into())
        })?;
        let known: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM locker_sites WHERE id = $1 AND status = 'active'")
                .bind(site_id)
                .fetch_optional(state.pool())
                .await
                .map_err(|e| CoreError::Internal(e.into()))?;
        if known.is_none() {
            return Err(CoreError::BadRequest("unknown locker_site_id".into()));
        }
        Some(site_id)
    } else {
        None
    };

    // ── Phase 3c: Dispatch checkout (Wave M2) ──────────────────────
    // The delivery address is required and geocoded (postcodes.io);
    // the geocode must fall inside an active rider zone (ST_Contains)
    // whose per-zone fee becomes the shipping cost. Fails closed: an
    // unresolvable postcode or no covering zone rejects the order.
    let mut dispatch_geo: Option<(f64, f64)> = None;
    let dispatch_zone: Option<(Uuid, String, Decimal)> = if fulfilment_method == "dispatch" {
        let address = body.shipping_address.as_ref().ok_or_else(|| {
            CoreError::BadRequest("delivery address is required for dispatch".into())
        })?;
        let postcode = address
            .get("postcode")
            .and_then(|p| p.as_str())
            .ok_or_else(|| CoreError::BadRequest("delivery address needs a postcode".into()))?;
        let client = crate::http_client::build_http_client();
        let Some((lat, lng)) = crate::services::geocode::geocode_postcode(&client, postcode).await
        else {
            return Err(CoreError::BadRequest(
                "We couldn't resolve that postcode — check it and try again".into(),
            ));
        };
        dispatch_geo = Some((lat, lng));
        let zone = sqlx::query_as::<_, (Uuid, String, Decimal)>(
            r"SELECT id, name, delivery_fee FROM dispatch_zones
              WHERE ST_Covers(area, ST_SetSRID(ST_MakePoint($1, $2), 4326)::geography)
              ORDER BY created_at ASC LIMIT 1",
        )
        .bind(lng)
        .bind(lat)
        .fetch_optional(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?
        .ok_or_else(|| {
            CoreError::BadRequest(
                "We don't deliver to that postcode yet — collection or a pickup point still works"
                    .into(),
            )
        })?;
        Some(zone)
    } else {
        None
    };

    // Vendor self-delivery (Wave M3): the vendor must flag it, and the
    // geocoded address must sit inside their radius. Fee = vendor's own.
    let vendor_delivery: Option<(Decimal,)> = if fulfilment_method == "vendor_delivery" {
        let Some(vid) = order_vendor else {
            return Err(CoreError::BadRequest(
                "vendor_delivery needs a restaurant basket".into(),
            ));
        };
        let vendor = state
            .vendor_repo()
            .get(vid)
            .await
            .map_err(|e| CoreError::Internal(e.into()))?
            .ok_or_else(|| CoreError::NotFound("Vendor not found".into()))?;
        if !vendor.vendor_delivers {
            return Err(CoreError::BadRequest(
                "This kitchen doesn't offer delivery to your door".into(),
            ));
        }
        let address = body.shipping_address.as_ref().ok_or_else(|| {
            CoreError::BadRequest("delivery address is required for delivery".into())
        })?;
        let postcode = address
            .get("postcode")
            .and_then(|p| p.as_str())
            .ok_or_else(|| CoreError::BadRequest("delivery address needs a postcode".into()))?;
        let client = crate::http_client::build_http_client();
        let Some((lat, lng)) = crate::services::geocode::geocode_postcode(&client, postcode).await
        else {
            return Err(CoreError::BadRequest(
                "We couldn't resolve that postcode — check it and try again".into(),
            ));
        };
        let Some((vlat, vlng)) = vendor.lat.zip(vendor.lng) else {
            return Err(CoreError::BadRequest(
                "This kitchen can't verify delivery distance yet".into(),
            ));
        };
        let km = crate::routes::orders::haversine_km(vlat, vlng, lat, lng);
        if km > vendor.vendor_delivery_radius_km {
            return Err(CoreError::BadRequest(
                "That address is outside this kitchen's delivery radius".into(),
            ));
        }
        dispatch_geo = Some((lat, lng));
        Some((vendor.vendor_delivery_fee,))
    } else {
        None
    };

    // ── Phase 4: Calculate shipping (honouring promo free_shipping) ──
    // Collection and locker orders carry no shipping — the strategy owns
    // fulfilment economics; the flat zone fee is the shipment strategy's
    // concern.
    let shipping_config = &state.brand_config().shipping;
    let shipping = if matches!(fulfilment_method, "collection" | "locker") {
        Decimal::ZERO
    } else if let Some((zone_fee,)) = &vendor_delivery {
        *zone_fee
    } else if let Some((_, _, zone_fee)) = &dispatch_zone {
        // Dispatch: the zone's per-drop fee replaces the country table.
        *zone_fee
    } else {
        calculate_shipping(
            country,
            subtotal,
            // Shipping waiver: a winning Black Friday rung waives the
            // flat-table fee exactly like a typed promo's free-shipping
            // perk; vendor/dispatch zone fees stay chargeable either way.
            applied_promo
                .as_ref()
                .map(|p| p.free_shipping)
                .or_else(|| bf_free_shipping.then_some(true)),
            shipping_config,
        )
    };
    let discount_amount = applied_promo
        .as_ref()
        .map_or(Decimal::ZERO, |p| p.discount_amount)
        + auto_discount;
    let total = (subtotal + shipping)
        .saturating_sub(discount_amount)
        .max(Decimal::ZERO);

    // ── Phase 4b: Shipping insurance (optional, opt-in) ────────────
    // Fee always comes from brand config, never from the client.
    let insurance_fee = if body.shipping_insurance {
        Decimal::from_f64_retain(shipping_config.insurance_cost).unwrap_or_default()
    } else {
        Decimal::ZERO
    };
    let total = total + insurance_fee;

    // ── Phase 4b: Clamp the courier tip (Wave E3) ─────────────────
    // Client signals intent; the server decides the amount. Tip is
    // folded into `total` (collected on every rail) but never into
    // `subtotal` (never commissionable).
    let tip_amount = body.tip_amount.unwrap_or(Decimal::ZERO);
    if tip_amount < Decimal::ZERO || tip_amount > MAX_TIP {
        return Err(CoreError::BadRequest(
            "Tip must be between £0.00 and £20.00".into(),
        ));
    }
    let total = total + tip_amount;

    // ── Phase 4c: Loyalty voucher (Wave F5) ───────────────────────
    // Guest orders cannot own vouchers — require authentication.
    let user_id = extract_user_id(headers, state);
    let voucher = match body
        .voucher_code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        Some(code) => {
            let Some(user_id) = user_id else {
                return Err(CoreError::BadRequest(
                    "Sign in to use a loyalty voucher".into(),
                ));
            };
            let v = state
                .loyalty_repo()
                .find_active_voucher(user_id, code)
                .await
                .map_err(|e| CoreError::Internal(e.into()))?
                .ok_or_else(|| CoreError::BadRequest("Voucher not available".into()))?;
            Some(v)
        }
        None => None,
    };
    let (shipping, total) = match &voucher {
        Some(v) if v.kind == "delivery" => {
            // Free delivery: cap the discount at the shipping cost.
            (
                Decimal::ZERO,
                (total - shipping).max(Decimal::ZERO) + Decimal::ZERO,
            )
        }
        Some(v) if v.kind == "amount" => {
            let off = Decimal::new(i64::from(v.value_pence), 2);
            (shipping, (total - off).max(Decimal::ZERO))
        }
        _ => (shipping, total),
    };

    // ── Phase 5: Generate order number + token ───────────────────
    // 6 random base32 chars: the old 4-decimal-digit space collided
    // under concurrent creation (observed as 500s on the fast local
    // stack at ~13 orders/s — birthday bound ~118 orders/day).
    let now = chrono::Utc::now();

    let mut order_number = fresh_order_number(&state.brand_config().brand.order_prefix, now);
    let token = Uuid::new_v4();

    // ── Phase 6: user_id was extracted at Phase 4c (voucher scope) ─

    tracing::info!(
        order_number = %order_number,
        email = %body.email,
        subtotal = %subtotal,
        shipping = %shipping,
        discount = %discount_amount,
        total = %total,
        user_id = ?user_id,
        promo_applied = applied_promo.is_some(),
        ref_code_present = body.ref_code.is_some(),
        "create_order: inserting order"
    );

    // ── Phase 7: Build input & persist atomically ────────────────
    //
    // v7 FX lock: resolve the customer's chosen display currency against
    // today's snapshot. GBP orders get identity values; non-GBP orders
    // fail with a 422 if no rate has been fetched for that currency today.
    let display_currency = body
        .chosen_display_currency
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("GBP")
        .to_uppercase();
    if !ecom_core::fx::FX_DISPLAY_CURRENCIES.contains(&display_currency.as_str()) {
        return Err(CoreError::Validation(format!(
            "Unsupported display currency: {display_currency}"
        )));
    }
    let (display_total, fx_rate_locked, fx_rate_locked_at, fx_rate_lock_expires_at, fx_rate_source) =
        if display_currency == "GBP" {
            (
                total,
                Decimal::ONE,
                now,
                now + chrono::Duration::seconds(ecom_core::fx::FX_LOCK_WINDOW_SECONDS),
                ecom_core::fx::FX_DEFAULT_SOURCE.to_string(),
            )
        } else {
            let snapshot = state
                .fx_rates_repo()
                .find_today(&display_currency)
                .await?
                .ok_or_else(|| {
                    CoreError::Validation(format!(
                        "No FX rate available for {display_currency} today. Please try again later."
                    ))
                })?;
            (
                (total * snapshot.rate).round_dp(2),
                snapshot.rate,
                snapshot.fetched_at,
                now + chrono::Duration::seconds(ecom_core::fx::FX_LOCK_WINDOW_SECONDS),
                snapshot.source,
            )
        };

    // Per-line notes come from the request (keyed by variant id); the
    // validated tuple carries the DB-facing fields.
    let notes_map: std::collections::HashMap<Uuid, Option<String>> = body
        .items
        .iter()
        .map(|i| (i.variant_id, i.notes.clone()))
        .collect();
    // Owned notes storage so the borrowed tuples can reference them.
    let notes_storage: Vec<Option<String>> = order_items_data
        .iter()
        .map(|(v, ..)| notes_map.get(&v.id).cloned().flatten())
        .collect();
    #[allow(clippy::type_complexity)] // mirrors ItemLine in ecom-db
    let items_for_repo: Vec<ecom_db::repositories::create_order_input::ItemLine<'_>> =
        order_items_data
            .iter()
            .zip(notes_storage.iter())
            .map(|((v, qty, line_extras, line_groups), notes)| {
                // Snapshot shape v2: flat extras stay `{name, price}`;
                // modifier groups append `{group, options:[{name,
                // price}]}`. Both freeze names + prices at order time
                // so catalog edits never rewrite history.
                let mut snapshot: Vec<serde_json::Value> = line_extras
                    .iter()
                    .map(|e| serde_json::json!({ "name": e.name, "price": e.price }))
                    .collect();
                for group in line_groups {
                    snapshot.push(serde_json::json!({
                        "group": group.name,
                        "options": group
                            .options
                            .iter()
                            .map(|o| serde_json::json!({
                                "name": o.name,
                                "price": o.price_delta
                            }))
                            .collect::<Vec<_>>(),
                    }));
                }
                let extras_json =
                    serde_json::to_value(snapshot).unwrap_or_else(|_| serde_json::json!([]));
                (
                    v.id,
                    v.product_name.as_str(),
                    v.name.as_str(),
                    v.price,
                    *qty,
                    notes.as_deref(),
                    extras_json,
                )
            })
            .collect();

    // Order insertion, retried once on an order-number collision
    // (astronomically rare with the 6-char suffix, but a 500 is worse
    // than a retry). The input is rebuilt per attempt because it
    // borrows the order number.
    // Delivery address snapshot with the geocode baked in — the
    // dispatch strategy reads lat/lng for nearest-rider auto-assign.
    let delivery_addr_snapshot = if matches!(fulfilment_method, "dispatch" | "vendor_delivery") {
        dispatch_geo.map(|(lat, lng)| {
            let mut addr = body
                .shipping_address
                .clone()
                .unwrap_or_else(|| serde_json::json!({}));
            if let Some(obj) = addr.as_object_mut() {
                obj.insert("lat".into(), serde_json::json!(lat));
                obj.insert("lng".into(), serde_json::json!(lng));
            }
            addr
        })
    } else {
        None
    };

    let mut attempt: u32 = 0;
    let created: Result<(Uuid, String, Uuid), CoreError> = loop {
        attempt += 1;
        // Gift layer: message only honored with wrap enabled, hard 500-char cap.
        let gift_wrap = body.gift_wrap.unwrap_or(false);
        let gift_message = if gift_wrap {
            match body.gift_message.as_deref().map(str::trim) {
                Some("") | None => None,
                Some(m) if m.len() > 500 => {
                    return Err(CoreError::BadRequest(
                        "Gift message must be 500 characters or fewer".into(),
                    ));
                }
                Some(m) => Some(m.to_string()),
            }
        } else {
            None
        };
        let input = CreateOrderInput {
            order_number: &order_number,
            email: &body.email,
            first_name: &body.first_name,
            last_name: &body.last_name,
            phone: body.phone.as_deref(),
            notes: body.notes.as_deref(),
            gift_wrap,
            gift_message: gift_message.as_deref(),
            subtotal,
            shipping_cost: shipping,
            total,
            shipping_insurance: body.shipping_insurance,
            consent_age: body.consent_age,
            consent_research: body.consent_research,
            consent_terms: body.consent_terms,
            consent_ads: body.consent_ads,
            insurance_fee,
            secure_token: token,
            shipping_address: body.shipping_address.as_ref(),
            billing_address: body.billing_address.as_ref(),
            user_id,
            payment_method: &body.payment_method,
            vendor_id: order_vendor,
            fulfilment_method,
            locker_site_id,
            scheduled_for: body.scheduled_for,
            tip_amount,
            delivery_address: delivery_addr_snapshot.as_ref(),
            locale: &body.locale,
            display_currency: &display_currency,
            display_total,
            fx_rate_locked,
            fx_rate_locked_at,
            fx_rate_source: &fx_rate_source,
            fx_rate_lock_expires_at,
            items: items_for_repo.as_slice(),
            // Refund quota applies automatically for signed-in customers.
            apply_credit: user_id.is_some(),
            applied_promo: applied_promo.clone().map(|p| AppliedPromo {
                promo_code_id: p.promo_code_id,
                code: p.code,
                discount_amount: p.discount_amount,
                free_shipping: p.free_shipping,
            }),
            // Black Friday sitewide discount (zero unless it won Phase 3a).
            // Stored in `discount_amount` with `promo_code(_id)` NULL —
            // attribution is by date window, never by code.
            auto_discount,
            referral_code: body.ref_code.as_deref(),
            attribution: if body.visitor_id.is_some()
                || body.client_session_id.is_some()
                || body.attribution_channel.is_some()
                || body.utm_source.is_some()
                || body.referrer.is_some()
                || body.landing_path.is_some()
            {
                Some(OrderAttribution {
                    visitor_id: body.visitor_id.as_deref(),
                    client_session_id: body.client_session_id.as_deref(),
                    channel: body.attribution_channel.as_deref(),
                    utm_source: body.utm_source.as_deref(),
                    utm_medium: body.utm_medium.as_deref(),
                    utm_campaign: body.utm_campaign.as_deref(),
                    utm_content: body.utm_content.as_deref(),
                    utm_term: body.utm_term.as_deref(),
                    referrer: body.referrer.as_deref(),
                    landing_path: body.landing_path.as_deref(),
                })
            } else {
                None
            },
        };
        match state.order_repo().create_order_with_items(&input).await {
            Ok(created) => break Ok(created),
            Err(e)
                if e.as_database_error()
                    .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
                    && attempt < 2 =>
            {
                drop(input);
                tracing::warn!("order number collision — retrying with a fresh suffix");
                order_number = fresh_order_number(&state.brand_config().brand.order_prefix, now);
            }
            Err(e) => {
                tracing::error!(error = %e, "create_order: FAILED to insert order with items");
                break Err(CoreError::from(e));
            }
        }
    };
    let (order_id, order_number, _) = created?;

    tracing::info!(order_id = %order_id, "create_order: order committed");

    // ── Emit domain event for realtime hub ─────────────────────────
    // Makes the order visible on the dispatch board and order status
    // page via WebSocket. Non-critical: emit failure doesn't fail order.
    if let Err(e) = sqlx::query(
        "INSERT INTO domain_events (id, topic, kind, payload)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(format!("order:{order_id}"))
    .bind("order.created")
    .bind(serde_json::json!({
        "order_id": order_id.to_string(),
        "fulfilment_method": body.fulfilment_method,
        "total": total.to_string(),
    }))
    .execute(state.pool())
    .await
    {
        tracing::warn!(
            error = %e,
            order_id = %order_id,
            "create_order: failed to emit order.created event (non-fatal)"
        );
    }

    // ── Analytics: immutable tax snapshot (best-effort) ───────────
    // Orders store VAT-inclusive totals, so the tax breakdown is derived
    // server-side from the same rules the public `/tax/calculate` endpoint
    // uses. A failure here must never fail checkout.
    let country_code = extract_country(&body).to_uppercase();
    if !country_code.is_empty() {
        let tax_rate_row = state
            .tax_repo()
            .find_by_country(&country_code, None)
            .await
            .ok()
            .flatten();
        let calc = ecom_db::repositories::tax_repo::calculate_tax(
            subtotal,
            &country_code,
            "GB",
            tax_rate_row.as_ref(),
        );
        if (!calc.tax_type.is_empty() || calc.tax_amount > Decimal::ZERO)
            && let Err(e) = sqlx::query(
                r"INSERT INTO order_tax_lines
                       (order_id, tax_type, country_code, taxable_base, rate, tax_amount)
                   VALUES ($1, $2, $3, $4, $5, $6)
                   ON CONFLICT DO NOTHING",
            )
            .bind(order_id)
            .bind(&calc.tax_type)
            .bind(&calc.country_code)
            .bind(calc.taxable_amount)
            .bind(calc.tax_rate)
            .bind(calc.tax_amount)
            .execute(state.pool())
            .await
        {
            tracing::debug!(error = %e, order_id = %order_id, "Failed to record tax snapshot");
        }
    }

    if let Some(session_id) = headers
        .get("x-session-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        && let Err(e) = state
            .checkout_session_repo()
            .mark_converted(&body.email, session_id, order_id)
            .await
    {
        tracing::debug!(error = %e, "Failed to mark checkout session converted");
    }

    // Reserve stock (FIFO batch allocation).
    // If reservation fails (insufficient stock), the order is still created
    // in pending_payment status — the customer can't pay for stock we don't have.
    // The admin can manually resolve or the reservation timeout worker will handle it.
    let reserve_items: Vec<crate::services::stock_service::ReserveItem> = order_items_data
        .iter()
        .map(|(v, qty, ..)| crate::services::stock_service::ReserveItem {
            variant_id: v.id,
            quantity: *qty,
        })
        .collect();

    if let Err(e) = state
        .stock_service()
        .reserve_for_order(order_id, &reserve_items)
        .await
    {
        tracing::error!(error = %e, order_id = %order_id, "Stock reservation failed — cancelling order");
        // Cancel the order since we can't fulfil it. Any applied refund
        // quota is returned to the customer's balance.
        let _ = state.order_repo().cancel(order_id).await;
        let _ = state.store_credit().restore_order_credit(order_id).await;
        return Err(CoreError::BadRequest(
            "Insufficient stock to complete your order. Please try again with a smaller quantity."
                .into(),
        ));
    }

    // Consume the loyalty voucher on success (after stock claim —
    // a failed creation must not burn the customer's voucher).
    if let (Some(v), Some(uid)) = (&voucher, user_id)
        && let Err(e) = state
            .loyalty_repo()
            .consume_voucher(uid, &v.code, order_id)
            .await
    {
        tracing::warn!(error = %e, order_id = %order_id, "voucher consumption failed");
    }

    // Record Prometheus business metrics
    let total_f64: f64 = total.try_into().unwrap_or(0.0);
    crate::metrics_registry::record_order_created(&body.payment_method, total_f64);

    // NOTE: Invoice is NOT sent on order creation. It's only sent AFTER
    // payment is confirmed (crypto poller or GoCardless webhook).
    // Promo usage + affiliate referral were recorded inside the same tx.

    // ── Phase 8: Send order confirmation email ───────────────────
    send_order_confirmation_email(
        state,
        OrderConfirmationEmailCtx {
            body: &body,
            order_items_data: &order_items_data,
            order_id,
            order_number: &order_number,
            token,
            subtotal,
            shipping,
            discount: discount_amount,
            insurance_fee,
            order_total: total,
            display_currency: &display_currency,
            display_total,
            created_at: now,
            shipping_address: body.shipping_address.clone(),
            payment_method: &body.payment_method,
        },
    )
    .await;

    // Identity stitching: link visitor to the customer email (checkout)
    if let Some(vid) = body.visitor_id.as_deref() {
        let _ = ecom_db::repositories::identity_links::link_visitor_to_email(
            state.pool(),
            vid,
            &body.email,
            "checkout",
            0.99,
        )
        .await;
    }

    let order_created = OrderCreated {
        order_id: order_id.to_string(),
        order_number,
        token: token.to_string(),
        subtotal,
        shipping,
        discount: discount_amount,
        insurance_enabled: body.shipping_insurance,
        insurance_fee,
        total,
        payment_method: body.payment_method.clone(),
        promotion: auto.as_ref().map(|r| OrderPromotionApplied {
            discount: r.discount,
            label: r.tier_label.clone(),
            free_shipping: r.free_shipping,
            credit_back_percent: r.credit_back_percent,
        }),
    };

    // Memory cache for same-process fast-path replay (DB persistence is
    // handled by the create_order_inner wrapper). The fingerprint rides
    // with the entry so the fast-path hit can compare payloads too.
    if let Some(idempotency_key) = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(std::string::ToString::to_string)
        && let Ok(response_json) = serde_json::to_string(&order_created)
        && let Ok(fp) = durable_fingerprint(&body)
    {
        ensure_idempotency_janitor();
        IDEMPOTENCY_CACHE.insert(
            idempotency_key,
            (response_json, fp, std::time::Instant::now()),
        );
    }

    Ok(Json(ApiResponse::ok(order_created)))
}

/// Validate order request: non-empty items, prohibited countries,
/// rail eligibility.
fn validate_order_request(
    body: &CreateOrderRequest,
    brand_config: &BrandConfig,
) -> Result<(), CoreError> {
    let food_ops = brand_config.features.food_ops;
    let research_use_consent = brand_config.features.research_use_consent;
    // Legal gates: server-side evidence that the customer attested 18+,
    // research-use-only, and accepted the terms. Client-only checkboxes
    // were unauditable; direct API calls bypassed them entirely.
    //
    // Gated on the `research_use_consent` brand flag (default ON — fail
    // closed) AND consulted only for non-food brands: the pharma consent
    // trio is meaningless for food orders, and food-ops brands must not
    // start 400ing because the flag defaults on. Ordinary-commerce
    // brands opt out with `research_use_consent = false` in brand.toml.
    if !food_ops
        && research_use_consent
        && (!body.consent_age || !body.consent_research || !body.consent_terms)
    {
        return Err(CoreError::BadRequest(
            "Order requires 18+ age confirmation, research-use acknowledgement and terms acceptance".into(),
        ));
    }
    if body.items.is_empty() {
        return Err(CoreError::BadRequest(
            "Order must contain at least one item".into(),
        ));
    }

    if let Some(addr) = &body.shipping_address
        && let Some(country) = addr.get("country").and_then(|c| c.as_str())
    {
        let country = country.to_uppercase();
        let prohibited = matches!(country.as_str(), "AU" | "NZ" | "JP");
        if prohibited {
            return Err(CoreError::BadRequest(
                "We are unable to ship to this country due to import restrictions. Please contact us for alternatives.".into(),
            ));
        }

        // Rail eligibility is brand configuration, not code. The six rule
        // fields declared per rail in brand.toml are evaluated by the same
        // matrix the storefront runs (`apps/web/src/lib/payment-rail.ts`), with
        // the compiled floor (`compiled_rail_rule`) filling any field a brand
        // leaves out. The three hardcoded arms this replaced had drifted from
        // checkout, which offers Revolut in GB and the six Wallid countries and
        // Pay by Bank nowhere else: every one of those orders was rejected here
        // with a 400 after the customer had already chosen the rail.
        //
        // Only the declared rules gate an order. `enabled` / `subscription_only`
        // stay checkout-display flags — the subscription flows create orders for
        // rails that one-off checkout hides.
        if !rail_offered(
            &brand_config.payments,
            body.payment_method.as_str(),
            &country,
            body.chosen_display_currency.as_deref(),
        ) {
            return Err(CoreError::BadRequest(rail_rejection_message(
                &body.payment_method,
            )));
        }
    }

    Ok(())
}

/// Customer-facing explanation for a rail the eligibility matrix rejected.
///
/// Keyed on the rail rather than the country: the copy has to name the rail and
/// what the customer can do instead, which a country-keyed table could not.
fn rail_rejection_message(method: &str) -> String {
    match method {
        "fena" => "Pay by Bank (UK) is only available for delivery to the United Kingdom. \
                   Please choose another payment method."
            .to_string(),
        "wallid" => "Pay by Bank (Europe) is only available for delivery to Belgium, France, \
                     Ireland, the Netherlands, Portugal, or Spain. UK deliveries must use \
                     Pay by Bank (UK)."
            .to_string(),
        "revolut" => "Revolut is not available for delivery to this country. \
                      Please choose another payment method."
            .to_string(),
        "wire_transfer" => "Wire transfer is not available for delivery to this country. \
                            Please choose another payment method."
            .to_string(),
        "niftipay" => "Card payments are only available for delivery to Czechia. \
                       Please choose another payment method."
            .to_string(),
        other => format!("{other} is not available for delivery to this country."),
    }
}

/// Fetch variants from DB, validate stock, compute subtotal.
/// A validated paid extra attached to an order line.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SelectedExtra {
    pub id: Uuid,
    pub name: String,
    pub price: Decimal,
}

async fn fetch_and_validate_variants(
    state: &AppState,
    body: &CreateOrderRequest,
) -> Result<
    (
        Vec<(
            VariantForOrder,
            i32,
            Vec<SelectedExtra>,
            Vec<SelectedModifierGroup>,
        )>,
        Decimal,
    ),
    CoreError,
> {
    let variant_ids: Vec<Uuid> = body.items.iter().map(|i| i.variant_id).collect();

    let db_variants = state
        .product_repo()
        .fetch_variants_active_by_ids(&variant_ids)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "create_order: failed to query variants");
            CoreError::Internal(e.into())
        })?;

    let variant_map: std::collections::HashMap<Uuid, VariantForOrder> =
        db_variants.into_iter().map(|v| (v.id, v)).collect();

    // Extras catalog for every product referenced by the basket.
    let product_ids: Vec<Uuid> = variant_map.values().filter_map(|v| v.product_id).collect();
    let extras_catalog: std::collections::HashMap<Uuid, (Uuid, String, Decimal)> =
        if product_ids.is_empty() {
            std::collections::HashMap::new()
        } else {
            state
                .product_repo()
                .fetch_extras_for_products(&product_ids)
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "create_order: failed to query extras");
                    CoreError::Internal(e.into())
                })?
                .into_iter()
                .map(|(id, product_id, name, price)| (id, (product_id, name, price)))
                .collect()
        };

    // Modifier groups for every product referenced by the basket,
    // keyed by owning product for per-line scoping.
    let groups_catalog = if product_ids.is_empty() {
        Vec::new()
    } else {
        state
            .product_repo()
            .fetch_modifier_groups_for_products(&product_ids)
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "create_order: failed to query modifier groups");
                CoreError::Internal(e.into())
            })?
    };
    let mut groups_by_product: std::collections::HashMap<Uuid, Vec<ModifierGroupSummary>> =
        std::collections::HashMap::new();
    for group in groups_catalog {
        groups_by_product
            .entry(group.product_id)
            .or_default()
            .push(group);
    }

    let mut subtotal = Decimal::ZERO;
    let mut order_items_data = Vec::with_capacity(body.items.len());

    for item in &body.items {
        let variant = variant_map.get(&item.variant_id).ok_or_else(|| {
            let err = format!("Variant {} not found", item.variant_id);
            tracing::error!(variant_id = %item.variant_id, "create_order: {}", err);
            CoreError::NotFound(err)
        })?;

        if variant.stock < item.quantity {
            return Err(CoreError::BadRequest(format!(
                "Insufficient stock for {}",
                variant_label(&variant.product_name, &variant.name)
            )));
        }

        // Validate the line's extras: each must exist, be active, and
        // belong to the variant's product.
        let selected = resolve_line_extras(
            &extras_catalog,
            &item.extras,
            variant.product_id,
            &variant_label(&variant.product_name, &variant.name),
        )?;

        // Validate the line's modifier-group selections: groups must
        // belong to the variant's product; option ids must exist in
        // their group; required groups must meet min_select; every
        // group must respect max_select (0 = unlimited).
        let product_groups = variant
            .product_id
            .and_then(|pid| groups_by_product.get(&pid))
            .cloned()
            .unwrap_or_default();
        let selected_groups = validate_modifier_groups(
            &product_groups,
            &item.modifier_groups,
            &variant_label(&variant.product_name, &variant.name),
        )?;

        let line_extra = selected
            .iter()
            .map(|e| e.price)
            .fold(Decimal::ZERO, |a, b| a + b);
        let line_modifier_delta = selected_groups
            .iter()
            .flat_map(|g| g.options.iter())
            .map(|o| o.price_delta)
            .fold(Decimal::ZERO, |a, b| a + b);
        subtotal +=
            (variant.price + line_extra + line_modifier_delta) * Decimal::from(item.quantity);
        order_items_data.push((variant.clone(), item.quantity, selected, selected_groups));
    }

    Ok((order_items_data, subtotal))
}

/// Validate one line's flat extras: each must exist in the catalog,
/// be active, and belong to the variant's product. Returns validated
/// selections with frozen names + prices.
pub fn resolve_line_extras(
    extras_catalog: &std::collections::HashMap<Uuid, (Uuid, String, Decimal)>,
    extra_ids: &[Uuid],
    product_id: Option<Uuid>,
    line_label: &str,
) -> Result<Vec<SelectedExtra>, CoreError> {
    let mut selected = Vec::with_capacity(extra_ids.len());
    for extra_id in extra_ids {
        let (extra_product_id, name, price) = extras_catalog.get(extra_id).ok_or_else(|| {
            CoreError::BadRequest(format!(
                "Extra {extra_id} is not available for {line_label}"
            ))
        })?;
        if product_id != Some(*extra_product_id) {
            return Err(CoreError::BadRequest(format!(
                "Extra {name} does not belong to {line_label}"
            )));
        }
        selected.push(SelectedExtra {
            id: *extra_id,
            name: name.clone(),
            price: *price,
        });
    }
    Ok(selected)
}

/// Enforce group ownership, option membership, and min/max selection
/// counts for one cart line. Returns the validated selections with
/// frozen names + deltas.
pub fn validate_modifier_groups(
    product_groups: &[ModifierGroupSummary],
    selections: &[CartModifierSelection],
    line_label: &str,
) -> Result<Vec<SelectedModifierGroup>, CoreError> {
    let groups_by_id: std::collections::HashMap<Uuid, &ModifierGroupSummary> =
        product_groups.iter().map(|g| (g.id, g)).collect();

    let mut validated = Vec::with_capacity(selections.len());
    for selection in selections {
        let group = groups_by_id.get(&selection.group_id).ok_or_else(|| {
            CoreError::BadRequest(format!(
                "Modifier group {} is not available for {line_label}",
                selection.group_id
            ))
        })?;
        let options_by_id: std::collections::HashMap<Uuid, &ModifierOptionSummary> =
            group.options.iter().map(|o| (o.id, o)).collect();
        let mut options = Vec::with_capacity(selection.option_ids.len());
        for option_id in &selection.option_ids {
            let option = options_by_id.get(option_id).ok_or_else(|| {
                CoreError::BadRequest(format!(
                    "Option {option_id} is not available in {} for {line_label}",
                    group.name
                ))
            })?;
            options.push(SelectedModifierOption {
                name: option.name.clone(),
                price_delta: option.price_delta,
            });
        }
        let max = if group.max_select == 0 {
            usize::MAX
        } else {
            usize::try_from(group.max_select).unwrap_or(usize::MAX)
        };
        if options.len() > max {
            return Err(CoreError::BadRequest(format!(
                "Choose at most {} options for {} on {line_label}",
                group.max_select, group.name
            )));
        }
        validated.push(SelectedModifierGroup {
            id: group.id,
            name: group.name.clone(),
            options,
        });
    }

    for group in product_groups {
        let count = validated
            .iter()
            .find(|s| s.id == group.id)
            .map_or(0, |s| s.options.len());
        let min = usize::try_from(group.min_select).unwrap_or(0);
        if group.required && count < min.max(1) {
            return Err(CoreError::BadRequest(format!(
                "{} requires a selection on {line_label}",
                group.name
            )));
        }
        if count < min {
            return Err(CoreError::BadRequest(format!(
                "Choose at least {} options for {} on {line_label}",
                group.min_select, group.name
            )));
        }
    }

    Ok(validated)
}

/// Human-readable label for a cart line: `Product (Variant)` when the
/// variant has a name, otherwise just the product name. Matches the
/// frontend's cart/order-summary rendering convention.
fn variant_label(product_name: &str, variant_name: &str) -> String {
    if variant_name.trim().is_empty() {
        product_name.to_string()
    } else {
        format!("{product_name} ({variant_name})")
    }
}

/// Calculate shipping cost based on country zone, subtotal threshold, or promo.
///
/// Returns zero when either:
///   1. The applied promo code grants free shipping, OR
///   2. The subtotal meets or exceeds the free-shipping threshold.
///
/// Otherwise returns the zone cost for `country`.
fn calculate_shipping(
    country: &str,
    subtotal: Decimal,
    promo_free_shipping: Option<bool>,
    shipping_config: &ShippingConfig,
) -> Decimal {
    if promo_free_shipping.unwrap_or(false) {
        return Decimal::ZERO;
    }
    let threshold = Decimal::from_f64_retain(shipping_config.free_threshold).unwrap_or_default();
    if subtotal >= threshold {
        Decimal::ZERO
    } else {
        shipping_config.shipping_cost_for_country(country)
    }
}

/// Extract the ISO country code from a create-order request.
fn extract_country(body: &CreateOrderRequest) -> &str {
    body.shipping_address
        .as_ref()
        .and_then(|a| a.get("country").and_then(|c| c.as_str()))
        .unwrap_or("GB")
}

/// Validate a promo code (if supplied) against the current cart and DB usage.
///
/// Returns:
/// - `Ok(None)` when no code was supplied.
/// - `Ok(Some(PromoApplication))` when the code is valid.
/// - `Err(BadRequest)` when the code is invalid or exhausted — caller sees 400.
type FreeGiftResolution = (
    Option<Decimal>,
    Option<(String, String, String, Uuid, Decimal)>,
);

async fn validate_and_apply_promo(
    state: &AppState,
    body: &CreateOrderRequest,
    subtotal: Decimal,
    country: &str,
    order_items_data: &[(
        VariantForOrder,
        i32,
        Vec<SelectedExtra>,
        Vec<SelectedModifierGroup>,
    )],
) -> Result<Option<PromoApplication>, CoreError> {
    let Some(code) = body
        .promo_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let promo_repo = state.promo_repo();
    let code_row: PromoCodeRow = promo_repo
        .find_by_code(code)
        .await?
        .ok_or_else(|| CoreError::BadRequest(format!("Promo code '{code}' not found")))?;

    let total_uses = promo_repo.count_uses(code_row.id).await?;
    let customer_uses = promo_repo
        .count_uses_by_email(code_row.id, &body.email)
        .await?;

    // Initial shipping estimate (without promo free_shipping) — only used
    // for the discount math in `validate_promo`.
    let shipping_config = &state.brand_config().shipping;
    let threshold = Decimal::from_f64_retain(shipping_config.free_threshold).unwrap_or_default();
    let est_shipping = if subtotal >= threshold {
        Decimal::ZERO
    } else {
        shipping_config.shipping_cost_for_country(country)
    };

    // For `free_gift` promos, resolve the target item from the actual cart
    // so the discount is computed from the DB price and the presence check
    // is authoritative.
    let (target_sku_price, gift_names) = if code_row.discount_type == "free_gift" {
        resolve_free_gift_target_for_order(&code_row, order_items_data)?
    } else {
        (None, None)
    };

    let validation = validate_promo(
        &code_row,
        subtotal,
        est_shipping,
        total_uses,
        customer_uses,
        None, // category not yet captured in cart; future work
        target_sku_price,
        gift_names,
    );

    if !validation.valid {
        return Err(CoreError::BadRequest(
            validation
                .error
                .unwrap_or_else(|| "Promo code is not valid".to_string()),
        ));
    }

    tracing::info!(
        code = %code_row.code,
        discount = %validation.discount_amount,
        free_shipping = validation.free_shipping,
        "Promo code applied"
    );

    Ok(Some(PromoApplication {
        promo_code_id: code_row.id,
        code: code_row.code.clone(),
        discount_amount: validation.discount_amount,
        free_shipping: validation.free_shipping,
    }))
}

/// Internal representation of a validated promo to be persisted with the order.
#[derive(Debug, Clone)]
struct PromoApplication {
    promo_code_id: Uuid,
    code: String,
    discount_amount: Decimal,
    free_shipping: bool,
}

/// Resolve the target SKU for a `free_gift` promo from the order line items.
///
/// Returns `Some(price)` when the target item is present in the cart,
/// otherwise `None`. Also returns human-readable names, the variant ID, and
/// the unit price for error messages / CTAs.
fn resolve_free_gift_target_for_order(
    code: &PromoCodeRow,
    order_items_data: &[(
        VariantForOrder,
        i32,
        Vec<SelectedExtra>,
        Vec<SelectedModifierGroup>,
    )],
) -> Result<FreeGiftResolution, CoreError> {
    let target_sku = code.target_sku.as_deref().ok_or_else(|| {
        CoreError::Internal(anyhow::anyhow!("free_gift promo is missing target_sku"))
    })?;

    for (v, ..) in order_items_data {
        if v.sku == target_sku {
            return Ok((
                Some(v.price),
                Some((
                    v.product_name.clone(),
                    v.name.clone(),
                    v.sku.clone(),
                    v.id,
                    v.price,
                )),
            ));
        }
    }

    Ok((None, None))
}

/// Extract `user_id` from JWT cookie or Bearer header if present.
fn extract_user_id(headers: &HeaderMap, state: &AppState) -> Option<Uuid> {
    // Try Bearer header first, then cookie.
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get(axum::http::header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .and_then(|cookie_header| {
                    cookie_header.split(';').find_map(|c| {
                        let c = c.trim();
                        c.strip_prefix("access_token=")
                    })
                })
        })?;
    let allow_legacy = std::env::var("AUTH_STRICT_TOKENS").map_or(true, |v| v != "1");
    let claims =
        ecom_auth::validate_access_token(token, &state.token_secrets().session, allow_legacy)
            .ok()?;
    claims.sub.parse::<Uuid>().ok()
}

/// Gift message for the confirmation email — requires the wrap flag,
/// trimmed, hard 500-char cap (mirrors the order-create validation).
fn gift_message_for_email(body: &CreateOrderRequest) -> Option<String> {
    if !body.gift_wrap.unwrap_or(false) {
        return None;
    }
    match body.gift_message.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(m) => Some(m[..m.len().min(500)].to_string()),
    }
}

/// Everything `send_order_confirmation_email` needs besides `state`, bundled
/// (the old 16-arg signature tripped `clippy::too_many_arguments`; this
/// refactor replaces the allow-suppression the parallel session had added).
struct OrderConfirmationEmailCtx<'a> {
    body: &'a CreateOrderRequest,
    order_items_data: &'a [(
        VariantForOrder,
        i32,
        Vec<SelectedExtra>,
        Vec<SelectedModifierGroup>,
    )],
    order_id: Uuid,
    order_number: &'a str,
    token: Uuid,
    subtotal: Decimal,
    shipping: Decimal,
    discount: Decimal,
    insurance_fee: Decimal,
    order_total: Decimal,
    display_currency: &'a str,
    display_total: Decimal,
    created_at: chrono::DateTime<chrono::Utc>,
    shipping_address: Option<serde_json::Value>,
    payment_method: &'a str,
}

async fn send_order_confirmation_email(state: &AppState, ctx: OrderConfirmationEmailCtx<'_>) {
    let OrderConfirmationEmailCtx {
        body,
        order_items_data,
        order_id,
        order_number,
        token,
        subtotal,
        shipping,
        discount,
        insurance_fee,
        order_total,
        display_currency,
        display_total,
        created_at,
        shipping_address,
        payment_method,
    } = ctx;
    let items_email = build_order_email_items(state, body, order_items_data, order_id).await;
    let total_display = format_amount(order_total);
    let shipping_display = format_amount(shipping);
    // Always rendered: the template shows the insurance line even when the
    // fee is zero so the guarantee is visible on every confirmation email.
    let insurance_display = format_amount(insurance_fee);
    // The table stays in GBP (the settlement currency); the customer's
    // chosen display currency (locked at checkout) is surfaced as a
    // "(≈ …)" note next to the total. Empty for GBP orders.
    let display_total_hint = if display_currency == "GBP" {
        String::new()
    } else {
        format!("{} {display_currency}", format_amount(display_total))
    };
    let order_date_display = created_at.format("%d %b %Y").to_string();
    let shipping_address_display =
        ecom_email::templates::format_shipping_address(shipping_address.as_ref());
    let payment_method_key = ecom_email::templates::payment_method_key(payment_method);

    if let Some(notifications) = state.notifications() {
        let token_str = token.to_string();
        if let Err(e) = notifications
            .send_order_confirmation(
                order_id,
                &body.email,
                &body.first_name,
                order_number,
                &order_date_display,
                &total_display,
                &shipping_display,
                &insurance_display,
                body.shipping_insurance,
                &format_amount(subtotal),
                &if discount.is_zero() {
                    String::new()
                } else {
                    format_amount(discount)
                },
                items_email.len(),
                items_email,
                &token_str,
                payment_method == "wire_transfer",
                &body.locale,
                shipping_address_display.clone(),
                &payment_method_key,
                &display_total_hint,
                body.notes.as_ref().and_then(|s| {
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t[..t.len().min(500)].to_string())
                    }
                }),
                body.gift_wrap.unwrap_or(false),
                gift_message_for_email(body),
            )
            .await
        {
            tracing::warn!(error = %e, "Failed to enqueue order confirmation email");
        }
    } else if let Some(sender) = state.email_sender() {
        send_order_confirmation_direct(
            state,
            body,
            sender,
            items_email,
            order_id,
            order_number,
            token,
            subtotal,
            discount,
            total_display,
            shipping_display,
            insurance_display,
            display_total_hint,
            order_date_display,
            shipping_address_display,
            payment_method_key,
        )
        .await;
    }
}

/// Direct-send path (no notification worker configured): render the
/// confirmation template with the email globals and hand it to the sender.
#[allow(clippy::too_many_arguments)]
async fn send_order_confirmation_direct(
    state: &AppState,
    body: &CreateOrderRequest,
    sender: &ecom_worker::EmailSender,
    items_email: Vec<OrderItemData>,
    order_id: Uuid,
    order_number: &str,
    token: Uuid,
    subtotal: Decimal,
    discount: Decimal,
    total_display: String,
    shipping_display: String,
    insurance_display: String,
    display_total_hint: String,
    order_date_display: String,
    shipping_address_display: Option<String>,
    payment_method_key: String,
) {
    let token_str = token.to_string();

    // Base from the same globals `render_email` uses below, so the link
    // matches the locale the template is actually rendered with. When no
    // globals are configured `render_email` returns None and no email is
    // sent, so an empty URL here is unreachable in output.
    let wire_payment_url = if body.payment_method == "wire_transfer" {
        state.email_globals().map_or_else(String::new, |g| {
            format!(
                "{}/payment/wire?token={token}&order_id={order_id}",
                g.storefront_base_url,
            )
        })
    } else {
        String::new()
    };

    let data = OrderConfirmationData {
        first_name: body.first_name.clone(),
        order_number: order_number.to_string(),
        order_date: order_date_display,
        total: total_display,
        shipping: shipping_display,
        insurance_fee: insurance_display,
        insurance_selected: body.shipping_insurance,
        subtotal: format_amount(subtotal),
        discount: if discount.is_zero() {
            String::new()
        } else {
            format_amount(discount)
        },
        item_count: items_email.len(),
        items: items_email,
        order_token: token_str,
        wire_payment_url,
        shipping_address: shipping_address_display,
        payment_method_key: payment_method_key.clone(),
        currency: DEFAULT_ORDER_EMAIL_CURRENCY.to_string(),
        display_total_hint,
        notes: body.notes.as_ref().and_then(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t[..t.len().min(500)].to_string())
            }
        }),
        gift_wrap: body.gift_wrap.unwrap_or(false),
        gift_message: gift_message_for_email(body),
    };

    // Render the template if email globals are configured; otherwise skip
    // the email (better than sending a malformed one with no brand info,
    // footer, or links). The customer's checkout locale drives both the body
    // translation and the subject line.
    let globals = state
        .email_globals()
        .cloned()
        .map(|g| g.with_locale(body.locale.clone()));
    match globals.as_ref().map(|g| {
        ecom_email::templates::render(
            ecom_email::templates::template_names::ORDER_CONFIRMATION,
            &data,
            g,
        )
    }) {
        Some(Ok(html)) => {
            let subject = globals.as_ref().map_or_else(
                || format!("Order Confirmation - {order_number}"),
                |g| {
                    ecom_email::i18n::subject(
                        &g.locale,
                        "subject_order_confirmation",
                        &[("order_number", order_number)],
                    )
                },
            );
            if let Err(e) = sender.send(&body.email, &subject, &html).await {
                tracing::warn!(error = %e, "Failed to enqueue order confirmation email");
            }
        }
        Some(Err(e)) => {
            tracing::warn!(error = %e, "Failed to render order confirmation template");
        }
        None => {
            tracing::warn!(
                "Email globals not configured — skipping direct-send order confirmation"
            );
        }
    }
}

/// Product thumbnails + per-line display strings for the confirmation email:
/// resolved from the persisted order items (LEFT JOIN to
/// `product_variants.image_url`) so the email and the order page show the
/// same images.
async fn build_order_email_items(
    state: &AppState,
    body: &CreateOrderRequest,
    order_items_data: &[(
        VariantForOrder,
        i32,
        Vec<SelectedExtra>,
        Vec<SelectedModifierGroup>,
    )],
    order_id: Uuid,
) -> Vec<OrderItemData> {
    let image_map: std::collections::HashMap<Uuid, Option<String>> = state
        .order_repo()
        .get_items(order_id)
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|i| (i.product_variant_id, i.image_url))
                .collect()
        })
        .unwrap_or_default();

    order_items_data
        .iter()
        .map(|(v, qty, line_extras, line_groups)| {
            let extras_total: Decimal = line_extras
                .iter()
                .map(|e| e.price)
                .chain(
                    line_groups
                        .iter()
                        .flat_map(|g| g.options.iter())
                        .map(|o| o.price_delta),
                )
                .fold(Decimal::ZERO, |a, b| a + b);
            let mut extras_display: Vec<String> = line_extras
                .iter()
                .map(|e| format!("{} (£{})", e.name, e.price))
                .collect();
            for group in line_groups {
                for option in &group.options {
                    extras_display.push(format!(
                        "{} — {} (£{})",
                        group.name, option.name, option.price_delta
                    ));
                }
            }
            OrderItemData {
                product_name: v.product_name.clone(),
                variant_name: v.name.clone(),
                price: format_amount(v.price + extras_total),
                quantity: *qty,
                line_total: format_amount((v.price + extras_total) * Decimal::from(*qty)),
                image_url: image_map.get(&v.id).cloned().flatten(),
                allergens: v.allergens.clone().unwrap_or_default(),
                extras: extras_display,
                notes: body
                    .items
                    .iter()
                    .find(|i| i.variant_id == v.id)
                    .and_then(|i| i.notes.clone()),
            }
        })
        .collect()
}

/// POST /api/v1/orders/lookup - find order by email + order number
pub async fn lookup_order(
    State(state): State<AppState>,
    Json(body): Json<LookupRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_email_and_order_number(&body.email, &body.order_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "id": order.id.to_string(),
        "order_number": order.order_number,
        "status": order.status,
        "total": order.total,
        "created_at": order.created_at.to_string(),
    }))))
}

/// `POST /orders/review-ticket` — exchange email + order number for a
/// short-lived ticket that authorizes ONE review submission against that
/// order (`review_ticket` on `POST /orders/{id}/review`).
///
/// This exists because verified-purchase reviews need a credential the
/// PDP's "write a review" flow can obtain without granting order-detail
/// access: the order `secure_token` (used by the email deep link) is a
/// bearer secret and deliberately never returned by `/orders/lookup`,
/// while a review ticket is order-scoped, action-scoped and 1-hour TTL'd.
/// Eligibility mirrors `submit_review`: the order must have a completed
/// experience status.
#[derive(Debug, Deserialize)]
pub struct ReviewTicketRequest {
    pub email: String,
    pub order_number: String,
}

pub async fn review_ticket(
    State(state): State<AppState>,
    Json(body): Json<ReviewTicketRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_email_and_order_number(&body.email, &body.order_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    let completed = matches!(
        order.status.as_str(),
        "delivered" | "shipped" | "paid" | "collected" | "ready_for_collection"
    );
    if !completed {
        return Err(CoreError::BadRequest(
            "Order must be completed before reviewing".into(),
        ));
    }

    let ticket =
        ecom_auth::generate_review_ticket(&order.id.to_string(), &state.token_secrets().session)?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order_id": order.id.to_string(),
        "ticket": ticket,
    }))))
}

/// GET /api/v1/orders/{token} - order detail by secure token
pub async fn get_order_by_token(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.order_repo();
    let order = repo
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(order.id).await?;

    // Locker fulfilment panel: destination site + pickup-code state. The
    // plaintext code is never stored or served — it lives in the buyer's
    // email only.
    let locker = if order.fulfilment_method == "locker" {
        let site = order.locker_site_id.map(|sid| {
            sqlx::query_as::<_, (String, serde_json::Value, serde_json::Value, Option<String>)>(
                "SELECT name, address, hours, instructions FROM locker_sites WHERE id = $1",
            )
            .bind(sid)
            .fetch_optional(state.pool())
        });
        let site = match site {
            Some(fut) => fut.await.map_err(|e| CoreError::Internal(e.into()))?,
            None => None,
        };
        let code_state: Option<(chrono::DateTime<chrono::Utc>, Option<String>)> = sqlx::query_as(
            "SELECT access_code_expires_at, door_label FROM delivery_run_stops
                  WHERE order_id = $1 AND kind = 'dropoff' AND status = 'dropped'
                  ORDER BY dropped_at DESC LIMIT 1",
        )
        .bind(order.id)
        .fetch_optional(state.pool())
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
        let (code_expires_at, door_label) = match &code_state {
            Some((t, d)) => (Some(t.to_rfc3339()), d.clone()),
            None => (None, None),
        };
        Some(serde_json::json!({
            "site": site.as_ref().map(|(n, a, h, i)| serde_json::json!({
                "name": n, "address": a, "hours": h, "instructions": i,
            })),
            "door_label": door_label,
            "ready": code_state.is_some(),
            "code_expires_at": code_expires_at,
            "code_sent_to": if code_state.is_some() { Some(order.email.clone()) } else { None },
        }))
    } else {
        None
    };

    // Recovery promo: exposed only while the order is still redeemable, so
    // the order page can offer the code-entry UI. The amount shown here is
    // computed by the same validate_promo the redeem route applies — the
    // page, the email, and the applied discount can never drift apart.
    let recovery_promo = if order.status == "pending_payment"
        && order.discount_amount == Decimal::ZERO
    {
        let mut found = None;
        if let Some(promo) = state
            .promo_repo()
            .find_recovery_promo_for_order(order.id)
            .await?
        {
            let validation = validate_recovery_promo(&promo, order.subtotal, order.shipping_cost);
            if validation.valid {
                let credit = recovery_credit_amount(
                    validation.discount_amount.round_dp(2),
                    order.fx_rate_locked,
                );
                found = Some(serde_json::json!({
                    "code": promo.code,
                    "discount_percent": promo.discount_value,
                    "valid_until": promo.valid_until,
                    "credit_amount": format!(
                        "{} {}",
                        format_amount(credit),
                        order.display_currency
                    ),
                }));
            }
        }
        found
    } else {
        None
    };

    let mut payload = serde_json::json!({ "order": order, "items": items });
    if let Some(promo) = recovery_promo {
        payload["recovery_promo"] = promo;
    }
    if let Some(locker) = locker {
        payload["locker"] = locker;
    }
    Ok(Json(ApiResponse::ok(payload)))
}

#[derive(Debug, Deserialize)]
pub struct RedeemPromoRequest {
    /// The recovery code shown in the abandoned-cart email.
    pub code: String,
}

/// POST /api/v1/orders/{token}/redeem-promo - apply the order's recovery code.
///
/// Applies the per-order abandoned-cart promo: recomputes `total` and
/// `display_total` (locked FX rate), snapshots `discount_amount`/`promo_code`,
/// and records the usage row — all atomically. Every payment provider reads
/// `orders.total` at payment-creation time, so the discounted amount flows
/// through every checkout path without provider changes.
///
/// Guards (re-checked atomically inside the transaction): order must be
/// `pending_payment`, have no existing discount, have no crypto payment row
/// (address-bound amounts can't change), and the code must be the one minted
/// for THIS order. Idempotent: re-applying an already-used code returns the
/// current discounted order.
pub async fn redeem_promo(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
    Json(body): Json<RedeemPromoRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.order_repo();
    let promo_repo = state.promo_repo();

    let order = repo
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.status != "pending_payment" {
        return Err(CoreError::Conflict(
            "This order is no longer awaiting payment".into(),
        ));
    }
    if order.discount_amount != Decimal::ZERO {
        return Err(CoreError::Conflict(
            "This order already has a discount applied".into(),
        ));
    }

    // Order-scoped single query: only the code minted for THIS order may
    // redeem here (a JOIN on the order's attached promo, so a code that
    // exists elsewhere in the system is treated exactly like a typo).
    let promo = promo_repo
        .find_attached_recovery_promo(order.id, body.code.trim())
        .await?
        .ok_or_else(|| CoreError::BadRequest("This code does not apply to this order".into()))?;

    // Single source of truth for the amount: the same validate_promo the
    // worker used to render the email's store-credit figure.
    let validation = validate_recovery_promo(&promo, order.subtotal, order.shipping_cost);
    if !validation.valid {
        return Err(CoreError::BadRequest(
            validation
                .error
                .unwrap_or_else(|| "This code is no longer valid".into()),
        ));
    }
    let discount = validation.discount_amount.round_dp(2);
    // total = subtotal + shipping − discount + insurance_fee (creation math).
    let new_total = order.subtotal + order.shipping_cost - discount + order.insurance_fee;
    let new_display_total = (new_total * order.fx_rate_locked).round_dp(2);

    match repo
        .redeem_abandoned_promo(
            order.id,
            promo.id,
            &promo.code,
            &order.email,
            discount,
            new_total,
            new_display_total,
        )
        .await?
    {
        RecoveryRedeemOutcome::Applied(updated)
        | RecoveryRedeemOutcome::AlreadyApplied(updated) => {
            let items = repo.get_items(updated.id).await?;
            Ok(Json(ApiResponse::ok(serde_json::json!({
                "order": updated,
                "items": items,
            }))))
        }
        RecoveryRedeemOutcome::RaceRejected => Err(CoreError::Conflict(
            "The order changed while applying your code — please refresh and try again".into(),
        )),
    }
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct ValidateCartRequest {
    pub items: Vec<CartItem>,
}

#[derive(Debug, Deserialize, serde::Serialize, utoipa::ToSchema)]
pub struct CartItem {
    pub variant_id: Uuid,
    pub quantity: i32,
    /// Customer special instructions for this line ("no onions").
    #[serde(default)]
    pub notes: Option<String>,
    /// Paid extra ids selected for this line (`product_extras.id`).
    #[serde(default)]
    pub extras: Vec<Uuid>,
    /// Modifier-group selections for this line (Wave E1). Each entry
    /// names a group and the option ids chosen within it.
    #[serde(default)]
    pub modifier_groups: Vec<CartModifierSelection>,
}

/// One group's selections on a cart line.
#[derive(Debug, Deserialize, serde::Serialize, utoipa::ToSchema)]
pub struct CartModifierSelection {
    pub group_id: Uuid,
    pub option_ids: Vec<Uuid>,
}

/// A validated modifier selection, snapshotted with frozen names and
/// price deltas (like [`SelectedExtra`]).
#[derive(Debug, Clone)]
pub struct SelectedModifierOption {
    pub name: String,
    pub price_delta: Decimal,
}

/// A validated group + its selected options.
#[derive(Debug, Clone)]
pub struct SelectedModifierGroup {
    pub id: Uuid,
    pub name: String,
    pub options: Vec<SelectedModifierOption>,
}

#[derive(Debug, Deserialize)]
pub struct ValidatePricesRequest {
    pub items: Vec<PriceCheckItem>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct PriceCheckItem {
    pub variant_id: Uuid,
    pub quantity: i32,
    pub price: Decimal,
}

#[derive(Debug, Serialize)]
pub struct PriceValidation {
    pub valid: bool,
    pub errors: Vec<PriceValidationError>,
}

#[derive(Debug, Serialize)]
pub struct PriceValidationError {
    pub variant_id: Uuid,
    pub message: String,
}

#[derive(Debug, Deserialize, serde::Serialize, utoipa::ToSchema)]
#[allow(clippy::struct_excessive_bools)]
pub struct CreateOrderRequest {
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub gift_wrap: Option<bool>,
    pub gift_message: Option<String>,
    pub notes: Option<String>,
    pub items: Vec<CartItem>,
    pub shipping_address: Option<serde_json::Value>,
    pub billing_address: Option<serde_json::Value>,
    /// Payment method selected at checkout: `crypto`, `gocardless`, or `gocardless_ibp`.
    /// Defaults to `crypto` if omitted for backward compatibility.
    #[serde(default = "default_payment_method")]
    pub payment_method: String,
    /// Fulfilment method for this order (see `ecom-fulfilment`).
    /// Absent (legacy clients) resolves to `shipment` — the exact
    /// historical path. `collection` is accepted only when the brand's
    /// `food_ops` gate is on; `locker` only when `food_lockers` is on.
    #[serde(default)]
    pub fulfilment_method: Option<String>,
    /// Locker site for `fulfilment_method = "locker"` checkout.
    #[serde(default)]
    pub locker_site_id: Option<Uuid>,
    /// Scheduled fire-at time (Wave E2, RFC3339). The kitchen should
    /// start prep at `scheduled_for − prep_minutes`. `None` = ASAP
    /// (the historical path). Validated against vendor hours + horizon.
    #[serde(default)]
    pub scheduled_for: Option<chrono::DateTime<chrono::Utc>>,
    /// Courier tip (Wave E3). The client only signals intent — the
    /// server clamps to `0 ≤ tip ≤ MAX_TIP` and folds it into `total`.
    #[serde(default)]
    pub tip_amount: Option<Decimal>,
    /// Loyalty voucher code (Wave F5): `delivery` zeroes shipping,
    /// `amount` subtracts its value from the total. Single-use, owned
    /// by the authenticated caller, consumed on success.
    #[serde(default)]
    pub voucher_code: Option<String>,
    /// Optional promo code entered at checkout (e.g. `"SAVE10"`).
    /// Validated against the DB; on success the discount is applied and a
    /// usage row recorded in the same transaction as the order.
    #[serde(default)]
    pub promo_code: Option<String>,
    /// Optional affiliate referral code (typically captured from `?ref=CODE`
    /// cookie). When the code matches an active affiliate, a commission row
    /// is recorded in the same transaction as the order. Unknown codes are
    /// silently ignored so checkout never fails on a stale cookie.
    #[serde(default)]
    pub ref_code: Option<String>,
    /// Customer locale (e.g. `"en"`, `"de"`, `"fr"`) used for transactional
    /// email rendering. Set by the frontend from the URL locale segment.
    /// Defaults to English so legacy clients that don't send this field
    /// keep working.
    #[serde(default = "default_locale")]
    pub locale: String,
    /// v7: customer's chosen display currency (one of `FX_DISPLAY_CURRENCIES`).
    /// Locks the FX rate at `OrderCreate` for 30 minutes. Defaults to `GBP`.
    #[serde(default)]
    pub chosen_display_currency: Option<String>,
    /// Opt-in to the shipping-insurance guarantee. The fee itself is derived
    /// server-side from brand config (`shipping.insurance_cost`) — the client
    /// only signals intent; never trust a client-supplied amount.
    #[serde(default)]
    pub shipping_insurance: bool,
    /// First-party analytics attribution captured at checkout (optional).
    /// Stored verbatim into `order_attribution` for durable revenue
    /// attribution. Never used for authorization.
    #[serde(default)]
    pub visitor_id: Option<String>,
    #[serde(default)]
    pub client_session_id: Option<String>,
    #[serde(default)]
    pub attribution_channel: Option<String>,
    #[serde(default)]
    pub utm_source: Option<String>,
    #[serde(default)]
    pub utm_medium: Option<String>,
    #[serde(default)]
    pub utm_campaign: Option<String>,
    #[serde(default)]
    pub utm_content: Option<String>,
    #[serde(default)]
    pub utm_term: Option<String>,
    #[serde(default)]
    pub referrer: Option<String>,
    #[serde(default)]
    pub landing_path: Option<String>,
    /// Consent evidence (18+ age attestation). REQUIRED — order creation
    /// rejects without it (legal gate for a research-materials store).
    #[serde(default)]
    pub consent_age: bool,
    /// Consent evidence (research-use-only acknowledgement). REQUIRED.
    #[serde(default)]
    pub consent_research: bool,
    /// Consent evidence (terms acceptance). REQUIRED.
    #[serde(default)]
    pub consent_terms: bool,
    /// OPTIONAL marketing consent (opt-in). Gates CAPI conversion uploads
    /// to Meta/TikTok/Google — no consent, no upload (UK GDPR/PECR).
    #[serde(default)]
    pub consent_ads: bool,
}

/// Default locale when the client doesn't send one. Matches the
/// `orders.locale` column default in the migration.
fn default_locale() -> String {
    "en".to_string()
}

/// Default payment method for backward compatibility with older clients.
fn default_payment_method() -> String {
    "crypto".to_string()
}

#[derive(Debug, Deserialize)]
pub struct LookupRequest {
    pub email: String,
    pub order_number: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CartValidation {
    pub valid: bool,
    pub items: Vec<ValidatedItem>,
    pub subtotal: Decimal,
    pub shipping: Decimal,
    pub total: Decimal,
    /// The winning automatic promotion (holiday calendar / standing
    /// ladder / legacy rule), quoted read-only — `None` when no layer is
    /// active for this subtotal. Additive field: existing consumers of
    /// `/orders/validate` are unaffected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promotion: Option<CartPromotionQuote>,
    /// The next rung above this subtotal, for "spend X more" nudges:
    /// from the winning layer when a rung is active, else the standing
    /// ladder's next rung. Additive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_tier: Option<CartNextTier>,
}

/// The next promotion rung above the cart's subtotal.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CartNextTier {
    /// Storefront label of the rung (e.g. "Gold").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Percentage off at the rung.
    pub discount_percent: u32,
    /// Pounds more needed to reach it.
    pub remaining: Decimal,
}

/// The quote-level automatic promotion surfaced by `POST /orders/validate`
/// — the same resolution order creation applies (Phase 3a parity).
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CartPromotionQuote {
    pub discount: Decimal,
    /// Storefront label of the winning tier (e.g. "Bronze — 10% off").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub free_shipping: bool,
    /// Post-payment store-credit percentage of the qualifying subtotal
    /// (granted by the PaymentConfirmed hook, not deducted here).
    pub credit_back_percent: u32,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ValidatedItem {
    pub variant_id: Uuid,
    pub product_name: String,
    pub variant_name: String,
    pub price: Decimal,
    pub quantity: i32,
    pub in_stock: bool,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OrderCreated {
    pub order_id: String,
    pub order_number: String,
    pub token: String,
    pub subtotal: Decimal,
    pub shipping: Decimal,
    /// Discount applied from a promo code (zero when none was used).
    pub discount: Decimal,
    /// Whether the customer opted into shipping insurance.
    pub insurance_enabled: bool,
    /// Insurance fee charged (zero when not opted in).
    pub insurance_fee: Decimal,
    pub total: Decimal,
    pub payment_method: String,
    /// The winning automatic promotion (Phase 3a: holiday calendar /
    /// standing ladder / legacy rule) as applied to this order — the
    /// storefront's confirmation display. `None` (omitted) when no
    /// layer was active. Additive field: existing consumers unaffected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promotion: Option<OrderPromotionApplied>,
}

/// The automatic promotion attribution on a created order.
#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OrderPromotionApplied {
    /// The combined automatic saving (promo-code discounts are reported
    /// separately by the promo record; this is the Phase 3a layer only).
    pub discount: Decimal,
    /// Storefront label of the winning tier (e.g. "Bronze").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether the winning tier waived the flat-table shipping fee.
    pub free_shipping: bool,
    /// Post-payment store-credit percentage of the qualifying subtotal.
    pub credit_back_percent: u32,
}

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct OrderBasic {
    id: Uuid,
    order_number: String,
    status: String,
    total: Decimal,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedOrders {
    pub orders: Vec<OrderBasic>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// GET /api/v1/orders/history - list orders for the current user
pub async fn order_history(
    State(state): State<AppState>,
    auth: AuthUser,
    axum::extract::Query(params): axum::extract::Query<PaginationParams>,
) -> Result<Json<ApiResponse<PaginatedOrders>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.order_repo();
    let page = params.page();
    let per_page = params.per_page();

    let (orders, total) = repo.list_by_user_id(user_id, page, per_page).await?;

    let order_basics: Vec<OrderBasic> = orders
        .into_iter()
        .map(|o| OrderBasic {
            id: o.id,
            order_number: o.order_number,
            status: o.status,
            total: o.total,
            created_at: o.created_at,
        })
        .collect();

    Ok(Json(ApiResponse::ok(PaginatedOrders {
        orders: order_basics,
        total,
        page: i64::from(page),
        per_page: i64::from(per_page),
    })))
}

/// GET /`api/v1/orders/history/:order_number` - order detail for the current user
pub async fn order_history_detail(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(order_number): Path<String>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let repo = state.order_repo();

    let order = repo
        .find_by_user_id_and_order_number(user_id, &order_number)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;
    let items = repo.get_items(order.id).await?;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order": order,
        "items": items,
    }))))
}

// ── Unit tests ───────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use ecom_core::brand_config::{PaymentConfig, PaymentProviderEntry, visible_rails};

    /// A shipping config matching brand.toml defaults for testing.
    fn test_shipping_config() -> ShippingConfig {
        ShippingConfig::default()
    }

    /// A valid create-order request for `country` paying by `method`.
    ///
    /// `currency` is `chosen_display_currency`, which the client sends for
    /// Wallid orders only (the engine's FX lock is Wallid-only) — see
    /// [`RailRule::is_visible`] for what that means for the wire.
    fn rail_order(country: &str, method: &str, currency: Option<&str>) -> CreateOrderRequest {
        CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: true,
            consent_research: true,
            consent_terms: true,
            consent_ads: false,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            gift_wrap: None,
            gift_message: None,
            notes: None,
            items: vec![CartItem {
                variant_id: Uuid::nil(),
                quantity: 1,
                notes: None,
                extras: Vec::new(),
                modifier_groups: Vec::new(),
            }],
            shipping_address: Some(serde_json::json!({"country": country})),
            billing_address: None,
            payment_method: method.into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: currency.map(std::string::ToString::to_string),
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        }
    }

    /// The rails `brand.toml` declares, each `enabled` and declaring no
    /// eligibility fields of its own.
    ///
    /// That is the point: the compiled floor ([`compiled_rail_rule`]) has to
    /// produce the whole matrix on its own, or a brand.toml that merely lists
    /// its rails would serve the storefront a different matrix from the one the
    /// API enforces.
    fn declared_brand_config() -> BrandConfig {
        BrandConfig {
            payments: PaymentConfig {
                providers: [
                    "fena",
                    "wallid",
                    "revolut",
                    "wire_transfer",
                    "crypto",
                    "niftipay",
                ]
                .into_iter()
                .map(|key| {
                    (
                        key.to_string(),
                        PaymentProviderEntry {
                            label: key.to_string(),
                            enabled: true,
                            ..PaymentProviderEntry::default()
                        },
                    )
                })
                .collect(),
                ..PaymentConfig::default()
            },
            ..BrandConfig::default()
        }
    }
    fn consent_on() -> BrandConfig {
        let mut config = declared_brand_config();
        config.features.research_use_consent = true;
        config
    }

    fn consent_off() -> BrandConfig {
        let mut config = declared_brand_config();
        config.features.research_use_consent = false;
        config
    }

    fn food_no_consent() -> BrandConfig {
        let mut config = consent_off();
        config.features.food_ops = true;
        config
    }

    #[test]
    fn calculate_shipping_zero_when_promo_grants_free_shipping() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("GB", Decimal::new(1000, 2), Some(true), &cfg);
        assert_eq!(shipping, Decimal::ZERO);
    }

    #[test]
    fn calculate_shipping_zero_above_threshold_without_promo() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("GB", Decimal::new(5000, 2), None, &cfg);
        assert_eq!(shipping, Decimal::ZERO);
    }

    #[test]
    fn calculate_shipping_uk_below_threshold() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("GB", Decimal::new(4999, 2), None, &cfg);
        assert_eq!(shipping, Decimal::new(300, 2)); // £3.00
    }

    #[test]
    fn calculate_shipping_eu_below_threshold() {
        // The default ShippingConfig has only uk + world zones — no eu zone.
        // Germany (DE) falls through to the catch-all world zone.
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("DE", Decimal::new(4999, 2), None, &cfg);
        assert_eq!(shipping, Decimal::new(1000, 2)); // £10.00 (world catch-all)
    }

    #[test]
    fn calculate_shipping_world_below_threshold() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("US", Decimal::new(4999, 2), None, &cfg);
        assert_eq!(shipping, Decimal::new(1000, 2)); // £10.00
    }

    #[test]
    fn calculate_shipping_zero_with_no_free_shipping_promo() {
        let cfg = test_shipping_config();
        // A percentage/fixed promo does NOT zero the shipping.
        let shipping = calculate_shipping("GB", Decimal::new(1000, 2), Some(false), &cfg);
        assert_eq!(shipping, Decimal::new(300, 2));
    }

    #[test]
    fn calculate_shipping_case_insensitive_country() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("gb", Decimal::new(1000, 2), None, &cfg);
        assert_eq!(shipping, Decimal::new(300, 2));
    }

    #[test]
    fn calculate_shipping_unknown_country_falls_to_catch_all() {
        let cfg = test_shipping_config();
        let shipping = calculate_shipping("AU", Decimal::new(1000, 2), None, &cfg);
        assert_eq!(shipping, Decimal::new(1000, 2)); // £10.00
    }

    #[test]
    fn order_created_serializes_with_discount_field() {
        let oc = OrderCreated {
            order_id: "00000000-0000-0000-0000-000000000000".into(),
            order_number: "KP-20260706-0001".into(),
            token: "11111111-1111-1111-1111-111111111111".into(),
            subtotal: Decimal::new(1000, 2),
            shipping: Decimal::new(300, 2),
            discount: Decimal::new(1000, 2),
            insurance_enabled: false,
            insurance_fee: Decimal::ZERO,
            total: Decimal::new(300, 2),
            payment_method: "crypto".into(),
            promotion: None,
        };
        let json = serde_json::to_value(&oc).expect("serialize");
        assert_eq!(json["discount"], "10.00");
        assert_eq!(json["subtotal"], "10.00");
        assert_eq!(json["shipping"], "3.00");
        assert_eq!(json["total"], "3.00");
    }

    #[test]
    fn create_order_request_accepts_promo_and_ref_code() {
        // Backward compatibility: clients that omit both fields still parse.
        let no_extras = r#"{
            "email": "a@b.com",
            "first_name": "A",
            "last_name": "B",
            "items": []
        }"#;
        let parsed: CreateOrderRequest = serde_json::from_str(no_extras).expect("parse minimal");
        assert_eq!(parsed.payment_method, "crypto");
        assert!(parsed.promo_code.is_none());
        assert!(parsed.ref_code.is_none());
        assert_eq!(parsed.locale, "en", "locale should default to en");

        let with_extras = r#"{
            "email": "a@b.com",
            "first_name": "A",
            "last_name": "B",
            "items": [],
            "promo_code": "SAVE10",
            "ref_code": "WYATT10",
            "locale": "de"
        }"#;
        let parsed: CreateOrderRequest = serde_json::from_str(with_extras).expect("parse extras");
        assert_eq!(parsed.promo_code.as_deref(), Some("SAVE10"));
        assert_eq!(parsed.ref_code.as_deref(), Some("WYATT10"));
        assert_eq!(parsed.locale, "de");
    }

    #[test]
    fn validate_order_request_rejects_prohibited_countries() {
        let mk = |country: &str| rail_order(country, "crypto", None);
        let config = declared_brand_config();

        assert!(validate_order_request(&mk("AU"), &config).is_err());
        assert!(validate_order_request(&mk("NZ"), &config).is_err());
        assert!(validate_order_request(&mk("JP"), &config).is_err());
        // Case-insensitive
        assert!(validate_order_request(&mk("au"), &config).is_err());
        // UK / US / EU OK
        assert!(validate_order_request(&mk("GB"), &config).is_ok());
        assert!(validate_order_request(&mk("US"), &config).is_ok());
        assert!(validate_order_request(&mk("DE"), &config).is_ok());
    }

    #[test]
    fn validate_order_request_accepts_every_rail_checkout_offers() {
        // The regression the rules table fixes: checkout offers Revolut in GB
        // and the six Wallid countries, and Pay by Bank nowhere else, and every
        // one of those orders used to be a 400 from the arm that rejected
        // Revolut there — after the customer had already chosen the rail.
        let config = declared_brand_config();

        for country in ["GB", "BE", "FR", "IE", "NL", "PT", "ES"] {
            assert!(
                validate_order_request(&rail_order(country, "revolut", None), &config).is_ok(),
                "revolut+{country} must be accepted"
            );
        }
        // The US is Revolut's only exclusion.
        assert!(validate_order_request(&rail_order("US", "revolut", None), &config).is_err());

        // Each bank rail is accepted exactly where it is the local rail.
        assert!(validate_order_request(&rail_order("GB", "fena", None), &config).is_ok());
        for country in ["US", "BE", "FR", "IE", "NL", "PT", "ES", "DE", "SE", "CZ"] {
            assert!(
                validate_order_request(&rail_order(country, "fena", None), &config).is_err(),
                "fena+{country} must be rejected"
            );
        }
        for country in ["BE", "FR", "IE", "NL", "PT", "ES"] {
            assert!(
                validate_order_request(&rail_order(country, "wallid", None), &config).is_ok(),
                "wallid+{country} must be accepted"
            );
        }
        for country in ["GB", "US", "DE", "SE", "CZ"] {
            assert!(
                validate_order_request(&rail_order(country, "wallid", None), &config).is_err(),
                "wallid+{country} must be rejected"
            );
        }

        // The wire yields to a local bank rail once the checkout currency is
        // one that rail cannot settle. Order creation only knows the currency
        // for Wallid orders (`chosen_display_currency` is Wallid-only, the
        // engine's FX lock), so a wire order stays available rather than being
        // rejected for a currency the request never carried.
        assert!(validate_order_request(&rail_order("GB", "wire_transfer", None), &config).is_ok());
        assert!(
            validate_order_request(&rail_order("GB", "wire_transfer", Some("USD")), &config)
                .is_ok()
        );
        assert!(
            validate_order_request(&rail_order("BE", "wire_transfer", Some("USD")), &config)
                .is_ok()
        );
        // …and never in the restricted Nordics + Poland.
        for country in ["SE", "DK", "NO", "PL", "FI"] {
            assert!(
                validate_order_request(&rail_order(country, "wire_transfer", None), &config)
                    .is_err(),
                "wire_transfer+{country} must be rejected"
            );
        }

        // Crypto is offered everywhere; NiftiPay is CZ-only.
        for country in ["GB", "US", "SE", "CZ"] {
            assert!(validate_order_request(&rail_order(country, "crypto", None), &config).is_ok());
        }
        assert!(validate_order_request(&rail_order("CZ", "niftipay", None), &config).is_ok());
        assert!(validate_order_request(&rail_order("GB", "niftipay", None), &config).is_err());

        // Case-insensitive, like the country gate beside it.
        assert!(validate_order_request(&rail_order("gb", "fena", None), &config).is_ok());
        assert!(validate_order_request(&rail_order("gb", "wallid", None), &config).is_err());
        assert!(validate_order_request(&rail_order("us", "revolut", None), &config).is_err());

        // A rail this brand does not declare stays ungated, as before the table.
        assert!(validate_order_request(&rail_order("GB", "stripe", None), &config).is_ok());
    }

    #[test]
    fn validate_order_request_rejects_empty_items() {
        let body = CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: true,
            consent_research: true,
            consent_terms: true,
            consent_ads: false,
            gift_wrap: None,
            gift_message: None,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            notes: None,
            items: vec![],
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: None,
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        };
        assert!(validate_order_request(&body, &consent_on()).is_err());
    }

    #[test]
    fn validate_order_request_consent_required_when_research_flag_on() {
        // Non-food brand with the research posture ON (the default):
        // missing any of the consent trio must 400.
        let mk = |consents: (bool, bool, bool)| CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: consents.0,
            consent_research: consents.1,
            consent_terms: consents.2,
            consent_ads: false,
            gift_wrap: None,
            gift_message: None,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            notes: None,
            items: vec![CartItem {
                variant_id: Uuid::nil(),
                quantity: 1,
                notes: None,
                extras: Vec::new(),
                modifier_groups: Vec::new(),
            }],
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: None,
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        };
        for missing in [
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            assert!(
                validate_order_request(&mk(missing), &consent_on()).is_err(),
                "consent trio {missing:?} must be rejected when research_use_consent is on"
            );
        }
        assert!(validate_order_request(&mk((true, true, true)), &consent_on()).is_ok());
    }

    #[test]
    fn validate_order_request_consent_skipped_when_research_flag_off() {
        // Ordinary-commerce opt-out (seller/carpentry case): the consent
        // trio is not required, and food_ops independently skips it too.
        let body = CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: false,
            consent_research: false,
            consent_terms: false,
            consent_ads: false,
            gift_wrap: None,
            gift_message: None,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            notes: None,
            items: vec![CartItem {
                variant_id: Uuid::nil(),
                quantity: 1,
                notes: None,
                extras: Vec::new(),
                modifier_groups: Vec::new(),
            }],
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: None,
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        };
        assert!(validate_order_request(&body, &consent_off()).is_ok());
        assert!(validate_order_request(&body, &food_no_consent()).is_ok());
    }

    /// The canonical rail matrix — the engine half of the shared contract
    /// (`apps/web/tests/fixtures/payment-rail-rules.json`, asserted by
    /// `apps/web/tests/unit/lib/payment-rail.test.ts`, and pinned to
    /// `brand.toml` by `scripts/lint-brand-drift.sh`).
    ///
    /// Each row lists the rails a country/currency pair offers in display order
    /// (`tab_order`, then key) — a list rather than a set, because the Pay by
    /// Bank group has to anchor first and a set check is what missed that.
    const CANONICAL_RAILS: &[(&str, &str, &[&str])] = &[
        // The US: the wire is the only fiat rail, Revolut is excluded.
        ("US", "GBP", &["wire_transfer", "crypto"]),
        ("US", "USD", &["wire_transfer", "crypto"]),
        // GB: fena is the local rail; the wire needs a USD checkout.
        ("GB", "GBP", &["fena", "revolut", "crypto"]),
        ("GB", "USD", &["fena", "revolut", "wire_transfer", "crypto"]),
        // The six Wallid countries, plus the USD case that re-admits the wire.
        ("BE", "EUR", &["wallid", "revolut", "crypto"]),
        (
            "BE",
            "USD",
            &["wallid", "revolut", "wire_transfer", "crypto"],
        ),
        ("FR", "EUR", &["wallid", "revolut", "crypto"]),
        ("IE", "EUR", &["wallid", "revolut", "crypto"]),
        ("NL", "EUR", &["wallid", "revolut", "crypto"]),
        ("PT", "EUR", &["wallid", "revolut", "crypto"]),
        ("ES", "EUR", &["wallid", "revolut", "crypto"]),
        // The restricted Nordics + Poland: Revolut + Crypto only, USD or not.
        ("SE", "USD", &["revolut", "crypto"]),
        ("DK", "SEK", &["revolut", "crypto"]),
        ("NO", "EUR", &["revolut", "crypto"]),
        ("PL", "EUR", &["revolut", "crypto"]),
        ("FI", "EUR", &["revolut", "crypto"]),
        // CZ: every global rail plus the Card row.
        (
            "CZ",
            "EUR",
            &["revolut", "wire_transfer", "crypto", "niftipay"],
        ),
        // No local bank rail and no restriction.
        ("DE", "EUR", &["revolut", "wire_transfer", "crypto"]),
        ("CH", "EUR", &["revolut", "wire_transfer", "crypto"]),
        ("JP", "EUR", &["revolut", "wire_transfer", "crypto"]),
    ];

    /// Every rail a brand.toml-style config declares.
    const ALL_RAILS: [&str; 6] = [
        "fena",
        "wallid",
        "revolut",
        "wire_transfer",
        "crypto",
        "niftipay",
    ];

    #[test]
    fn rail_guard_full_matrix() {
        let config = declared_brand_config();
        for &(country, currency, expected) in CANONICAL_RAILS {
            assert_eq!(
                visible_rails(&config.payments, country, Some(currency)),
                expected.to_vec(),
                "visible rails for {country}/{currency}"
            );
            // Every row the storefront shows must survive order creation, and
            // every rail it hides must not — the invariant that had broken.
            for rail in ALL_RAILS {
                assert_eq!(
                    rail_offered(&config.payments, rail, country, Some(currency)),
                    expected.contains(&rail),
                    "rail_offered({rail}, {country}, {currency})"
                );
            }
        }
    }

    #[test]
    fn rail_guard_rejects_prohibited_destinations_and_ignores_a_missing_address() {
        let config = declared_brand_config();
        // A prohibited destination never reaches the rail gate, whatever it pays
        // with; the no-address case has no country to gate on at all.
        for country in ["AU", "NZ", "JP", "au"] {
            for method in ALL_RAILS {
                assert!(
                    validate_order_request(&rail_order(country, method, None), &config).is_err(),
                    "{method}+{country} must be rejected as a prohibited destination"
                );
            }
        }
        let mut no_addr = rail_order("GB", "fena", None);
        no_addr.shipping_address = None;
        assert!(validate_order_request(&no_addr, &config).is_ok());
    }

    #[test]
    fn extract_country_defaults_to_gb() {
        let body = CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: true,
            consent_research: true,
            consent_terms: true,
            consent_ads: false,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            gift_wrap: None,
            gift_message: None,
            notes: None,
            items: vec![CartItem {
                variant_id: Uuid::nil(),
                quantity: 1,
                notes: None,
                extras: Vec::new(),
                modifier_groups: Vec::new(),
            }],
            shipping_address: None,
            billing_address: None,
            payment_method: "crypto".into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: None,
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        };
        assert_eq!(extract_country(&body), "GB");
    }

    #[test]
    fn extract_country_reads_from_shipping_address() {
        let body = CreateOrderRequest {
            fulfilment_method: None,
            locker_site_id: None,
            consent_age: true,
            consent_research: true,
            consent_terms: true,
            consent_ads: false,
            email: "a@b.com".into(),
            first_name: "A".into(),
            last_name: "B".into(),
            phone: None,
            gift_wrap: None,
            gift_message: None,
            notes: None,
            items: vec![CartItem {
                variant_id: Uuid::nil(),
                quantity: 1,
                notes: None,
                extras: Vec::new(),
                modifier_groups: Vec::new(),
            }],
            shipping_address: Some(serde_json::json!({"country": "DE"})),
            billing_address: None,
            payment_method: "crypto".into(),
            promo_code: None,
            ref_code: None,
            locale: "en".into(),
            voucher_code: None,
            tip_amount: None,
            scheduled_for: None,
            chosen_display_currency: None,
            shipping_insurance: false,
            visitor_id: None,
            client_session_id: None,
            attribution_channel: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer: None,
            landing_path: None,
        };
        assert_eq!(extract_country(&body), "DE");
    }

    #[test]
    fn calculate_shipping_zero_when_promo_grants_free_shipping_above_threshold() {
        let cfg = test_shipping_config();
        // Even with a high subtotal, promo free_shipping should still zero shipping.
        let shipping = calculate_shipping("GB", Decimal::new(10000, 2), Some(true), &cfg);
        assert_eq!(shipping, Decimal::ZERO);
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use rust_decimal::Decimal;

    #[test]
    fn snapshot_order_created_response() {
        let response = OrderCreated {
            order_id: "00000000-0000-0000-0000-000000000000".into(),
            order_number: "KP-20260706-0001".into(),
            token: "11111111-1111-1111-1111-111111111111".into(),
            subtotal: Decimal::new(3000, 2),
            shipping: Decimal::new(499, 2),
            discount: Decimal::new(300, 2),
            insurance_enabled: false,
            insurance_fee: Decimal::ZERO,
            total: Decimal::new(3199, 2),
            payment_method: "crypto".into(),
            promotion: None,
        };
        let json = serde_json::to_value(&response).unwrap();
        insta::assert_json_snapshot!("order_created", json, {
            ".order_id" => "[uuid]",
            ".token" => "[uuid]",
        });
    }

    #[test]
    fn snapshot_cart_validation_response() {
        let validation = CartValidation {
            valid: true,
            items: vec![],
            subtotal: Decimal::new(2999, 2),
            shipping: Decimal::ZERO,
            total: Decimal::new(2999, 2),
            promotion: None,
            next_tier: None,
        };
        let json = serde_json::to_value(&validation).unwrap();
        insta::assert_json_snapshot!("cart_validation", json);
    }
}

// ── Locker pickup-code verification (buyer self-collect) ────────────

/// Pickup-code verification request.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct PickupCodeRequest {
    /// The 6-digit code emailed to the buyer at locker drop.
    pub code: String,
}

/// Pickup-code verification response.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct PickupCodeResponse {
    pub collected: bool,
    pub order_number: String,
}

/// Constant-time equality for equal-length strings (hex hashes).
fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Per-token brute-force limiter: 10 attempts/hour (10^6 code space).
static PICKUP_ATTEMPTS: std::sync::LazyLock<dashmap::DashMap<String, Vec<std::time::Instant>>> =
    std::sync::LazyLock::new(dashmap::DashMap::new);
const PICKUP_ATTEMPT_WINDOW: std::time::Duration = std::time::Duration::from_hours(1);
const PICKUP_MAX_ATTEMPTS: usize = 10;

#[utoipa::path(
    post,
    path = "/api/v1/orders/{token}/pickup-code",
    tag = "orders",
    request_body = PickupCodeRequest,
    responses(
        (status = 200, description = "Code verified — order collected",
         body = ecom_core::ApiResponse<PickupCodeResponse>),
        (status = 401, description = "Wrong code"),
        (status = 404, description = "Order or pickup stop not found"),
        (status = 429, description = "Too many attempts"),
    )
)]
#[allow(clippy::too_many_lines)]
pub async fn verify_pickup_code(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
    Json(body): Json<PickupCodeRequest>,
) -> Result<Json<ApiResponse<PickupCodeResponse>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    // Brute-force gate first: prune expired attempts, count the rest.
    let now = std::time::Instant::now();
    let mut attempts = PICKUP_ATTEMPTS.entry(token.to_string()).or_default();
    attempts.retain(|t| now.duration_since(*t) < PICKUP_ATTEMPT_WINDOW);
    if attempts.len() >= PICKUP_MAX_ATTEMPTS {
        return Err(CoreError::BadRequest(
            "Too many attempts — try again in an hour".into(),
        ));
    }
    drop(attempts);

    if order.status != "ready_for_collection" || order.fulfilment_method != "locker" {
        return Err(CoreError::BadRequest(
            "This order is not awaiting pickup".into(),
        ));
    }

    let stop: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id, access_code_hash FROM delivery_run_stops
          WHERE order_id = $1 AND kind = 'dropoff' AND status = 'dropped'
            AND access_code_hash IS NOT NULL
            AND (access_code_expires_at IS NULL OR access_code_expires_at > now())
          ORDER BY dropped_at DESC LIMIT 1",
    )
    .bind(order.id)
    .fetch_optional(state.pool())
    .await?;
    let Some((_stop_id, code_hash)) = stop else {
        return Err(CoreError::NotFound("No pickup code on file".into()));
    };

    // Constant-time compare of the salted SHA-256s (hash_pickup_code
    // uppercases and trims — mirror that normalization).
    let supplied = ecom_auth::hash_pickup_code(body.code.trim());
    if !ct_eq(&supplied, &code_hash) {
        PICKUP_ATTEMPTS
            .entry(token.to_string())
            .or_default()
            .push(now);
        return Err(CoreError::Unauthorized);
    }

    // Verified — flip to collected (CAS + outbox event, one statement).
    let event_id = Uuid::now_v7();
    let flipped = sqlx::query_scalar::<_, bool>(
        r"WITH claimed AS (
               UPDATE orders
                  SET status = 'collected', updated_at = now()
                WHERE id = $1 AND status = 'ready_for_collection'
                RETURNING id
           ), event AS (
               INSERT INTO domain_events (id, topic, kind, payload)
               SELECT $2, 'order:' || $1::text, 'order.collected',
                      jsonb_build_object('order_id', $1::text)
               WHERE EXISTS (SELECT 1 FROM claimed)
               RETURNING true
           )
           SELECT EXISTS (SELECT 1 FROM event)",
    )
    .bind(order.id)
    .bind(event_id)
    .fetch_one(state.pool())
    .await?;
    if !flipped {
        return Err(CoreError::Conflict(
            "Order is no longer awaiting pickup".into(),
        ));
    }
    PICKUP_ATTEMPTS.remove(&token.to_string());
    tracing::info!(order_id = %order.id, "locker pickup verified by buyer code");

    Ok(Json(ApiResponse::ok(PickupCodeResponse {
        collected: true,
        order_number: order.order_number,
    })))
}

/// Response for `POST /orders/{token}/door-open`.
#[derive(Debug, Serialize)]
pub struct DoorOpenResponse {
    pub command_id: Uuid,
    /// `queued | delivered | acked | failed` — sim driver acks instantly.
    pub status: String,
    pub door_label: String,
}

/// Door-open attempt limiter: 6/hour per token (stricter than the code
/// gate — each attempt actuates hardware in production).
static DOOR_ATTEMPTS: std::sync::LazyLock<dashmap::DashMap<String, Vec<std::time::Instant>>> =
    std::sync::LazyLock::new(dashmap::DashMap::new);
const DOOR_ATTEMPT_WINDOW: std::time::Duration = std::time::Duration::from_hours(1);
const DOOR_MAX_ATTEMPTS: usize = 6;
/// Body for `POST /orders/{token}/door-open`.
#[derive(Debug, Deserialize)]
pub struct DoorOpenBody {
    /// The 6-digit pickup code — the single credential: it verifies
    /// before actuation but does NOT mark the order collected (the
    /// separate pickup-code verify does that).
    pub code: String,
}

/// `POST /api/v1/orders/{token}/door-open` — actuate the buyer's locker
/// door. The pickup code is the single credential: verified here
/// against the same salted hash as pickup-code (without flipping the
/// order to collected). Guards: token, locker fulfilment, status
/// `ready_for_collection`, a door assigned at drop, per-token rate
/// limit. Idempotent per order: re-requests return the same command
/// (one live unlock, no double-actuation).
///
/// # Errors
///
/// 400 when the order isn't awaiting pickup or has no assigned door;
/// 401 on a wrong code; 404 unknown token/stop; 429 past the limits.
pub async fn door_open(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
    Json(body): Json<DoorOpenBody>,
) -> Result<Json<ApiResponse<DoorOpenResponse>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    if order.fulfilment_method != "locker" || order.status != "ready_for_collection" {
        return Err(CoreError::BadRequest(
            "Door open is only available while the order is awaiting pickup".into(),
        ));
    }

    // The assigned drop with an unexpired code — same lookup semantics
    // as pickup-code verify (hash compare, expiry, attempt accounting).
    let stop: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT s.door_label, s.access_code_hash FROM delivery_run_stops s
          WHERE s.order_id = $1 AND s.kind = 'dropoff' AND s.status = 'dropped'
            AND s.access_code_hash IS NOT NULL
            AND (s.access_code_expires_at IS NULL OR s.access_code_expires_at > now())
          ORDER BY s.dropped_at DESC LIMIT 1",
    )
    .bind(order.id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;
    let Some((door_label, code_hash)) = stop else {
        return Err(CoreError::NotFound(
            "No locker drop found for this order".into(),
        ));
    };
    let Some(door_label) = door_label else {
        return Err(CoreError::BadRequest(
            "No locker door was assigned to this order — contact support".into(),
        ));
    };

    // Constant-time compare (mirror pickup-code normalization).
    let supplied = ecom_auth::hash_pickup_code(body.code.trim());
    if !ct_eq(&supplied, &code_hash) {
        return Err(CoreError::Unauthorized);
    }

    // Hammering gate (each attempt actuates hardware in production —
    // stricter than the code-verify limit).
    let now = std::time::Instant::now();
    let mut attempts = DOOR_ATTEMPTS.entry(token.to_string()).or_default();
    attempts.retain(|t| now.duration_since(*t) < DOOR_ATTEMPT_WINDOW);
    if attempts.len() >= DOOR_MAX_ATTEMPTS {
        return Err(CoreError::BadRequest(
            "Too many door-open attempts — try again in an hour".into(),
        ));
    }
    attempts.push(now);
    drop(attempts);

    // Actuation: hardware driver when installed (jammed/unknown doors
    // surface as 400s), simulated driver otherwise. Without the
    // `delivery` feature there is no hardware path at all.
    #[cfg(feature = "delivery")]
    if let Some(driver) = state.tcn_driver() {
        actuate_driver(
            &state,
            driver.as_ref(),
            order.locker_site_id,
            order.id,
            &door_label,
        )
        .await?;
    }

    match crate::services::locker_door::request_open(
        order.id,
        order.locker_site_id,
        door_label.clone(),
    )
    .await
    {
        crate::services::locker_door::OpenOutcome::Ok { command_id, status } => {
            Ok(Json(ApiResponse::ok(DoorOpenResponse {
                command_id,
                status: status.as_str().to_string(),
                door_label,
            })))
        }
        crate::services::locker_door::OpenOutcome::NoDoor => Err(CoreError::BadRequest(
            "No locker door was assigned to this order — contact support".into(),
        )),
    }
}

/// Actuate a locker door via the installed hardware driver, mapping
/// hardware faults to customer-safe errors and FSMS-05 evidence rows.
///
/// # Errors
///
/// 400 when the door is unavailable (unknown/jammed); 500 on driver
/// failure.
#[cfg(feature = "delivery")]
async fn actuate_driver(
    state: &AppState,
    driver: &dyn ops_devices::driver::TcnDriver,
    locker_site_id: Option<Uuid>,
    order_id: Uuid,
    door_label: &str,
) -> Result<(), CoreError> {
    let door_id = format!(
        "{}:{door_label}",
        locker_site_id.map_or_else(String::new, |id| id.to_string())
    );
    match driver.open_door(&door_id).await {
        Ok(_) => Ok(()),
        Err(
            ops_devices::driver::DriverError::UnknownDoor(_)
            | ops_devices::driver::DriverError::DoorJammed(_),
        ) => {
            // FSMS-05: a door that refuses actuation is a
            // food-safety-relevant fault — evidence pack row.
            crate::services::fsms::record(
                state.pool(),
                crate::services::fsms::FsmsKind::DoorFault,
                crate::services::fsms::FsmsEvent {
                    locker_site_id,
                    door_label: Some(door_label),
                    detail: "door refused actuation during customer collection",
                    order_id: Some(order_id),
                    ..Default::default()
                },
            )
            .await;
            Err(CoreError::BadRequest(format!(
                "Locker door {door_label} is not available — contact support"
            )))
        }
        Err(e) => {
            tracing::warn!(error = %e, "TCN driver door-open failed");
            crate::services::fsms::record(
                state.pool(),
                crate::services::fsms::FsmsKind::DoorFault,
                crate::services::fsms::FsmsEvent {
                    locker_site_id,
                    door_label: Some(door_label),
                    detail: "driver error during customer collection",
                    order_id: Some(order_id),
                    ..Default::default()
                },
            )
            .await;
            Err(CoreError::Internal(anyhow::anyhow!("locker unavailable")))
        }
    }
}

#[cfg(test)]
mod order_hours_tests {
    use super::within_order_hours;

    fn utc_at(h: u32, m: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 9, 9, h, m, 0).unwrap()
    }

    #[test]
    fn empty_window_is_24_7() {
        assert!(within_order_hours("", utc_at(3, 0), 0));
        assert!(within_order_hours("garbage", utc_at(3, 0), 0));
    }

    #[test]
    fn normal_window_enforced_in_local_time() {
        // 11:00-23:00 window, deployment at UTC+1: local 12:00 = 11:00 UTC.
        assert!(within_order_hours("11:00-23:00", utc_at(11, 0), 1));
        // Local 23:30 (22:30 UTC) — after close.
        assert!(!within_order_hours("11:00-23:00", utc_at(22, 30), 1));
        // Local 09:30 (08:30 UTC) — before open.
        assert!(!within_order_hours("11:00-23:00", utc_at(8, 30), 1));
    }

    #[test]
    fn midnight_wrapping_window() {
        // 22:00-02:00 late-night: local 23:00 (22:00 UTC) inside.
        assert!(within_order_hours("22:00-02:00", utc_at(22, 0), 0));
        // Local 01:00 inside (wrap side).
        assert!(within_order_hours("22:00-02:00", utc_at(1, 0), 0));
        // Local 03:00 outside.
        assert!(!within_order_hours("22:00-02:00", utc_at(3, 0), 0));
    }

    #[test]
    fn window_boundaries() {
        // Open boundary inclusive, close boundary exclusive.
        assert!(within_order_hours("11:00-23:00", utc_at(10, 0), 1)); // local 11:00
        assert!(!within_order_hours("11:00-23:00", utc_at(22, 0), 1)); // local 23:00 = exclusive close
        assert!(within_order_hours("11:00-23:00", utc_at(10, 59), 1)); // local 11:59 in
    }
}

#[cfg(test)]
mod modifier_group_tests {
    use super::*;
    use ecom_db::repositories::product_repo::{ModifierGroupSummary, ModifierOptionSummary};

    fn group(
        id: Uuid,
        required: bool,
        min: i32,
        max: i32,
        options: Vec<(Uuid, &str, &str)>,
    ) -> ModifierGroupSummary {
        ModifierGroupSummary {
            id,
            product_id: Uuid::nil(),
            name: "Choose a side".into(),
            required,
            min_select: min,
            max_select: max,
            options: options
                .into_iter()
                .map(|(oid, name, delta)| ModifierOptionSummary {
                    id: oid,
                    name: name.into(),
                    price_delta: Decimal::from_str_exact(delta).unwrap(),
                })
                .collect(),
        }
    }

    #[test]
    fn required_group_satisfied() {
        let g = group(
            Uuid::nil(),
            true,
            1,
            1,
            vec![(Uuid::now_v7(), "Chips", "2.50")],
        );
        let sel = CartModifierSelection {
            group_id: Uuid::nil(),
            option_ids: vec![g.options[0].id],
        };
        let out = validate_modifier_groups(std::slice::from_ref(&g), &[sel], "Adana").unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].options[0].name, "Chips");
        assert_eq!(
            out[0].options[0].price_delta,
            Decimal::from_str_exact("2.50").unwrap()
        );
    }

    #[test]
    fn required_group_missing_rejected() {
        let g = group(
            Uuid::nil(),
            true,
            1,
            1,
            vec![(Uuid::now_v7(), "Chips", "2.50")],
        );
        let err = validate_modifier_groups(std::slice::from_ref(&g), &[], "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }

    #[test]
    fn max_select_exceeded_rejected() {
        let g = group(
            Uuid::nil(),
            false,
            0,
            1,
            vec![
                (Uuid::now_v7(), "Chips", "2.50"),
                (Uuid::now_v7(), "Rice", "3.00"),
            ],
        );
        let sel = CartModifierSelection {
            group_id: Uuid::nil(),
            option_ids: vec![g.options[0].id, g.options[1].id],
        };
        let err = validate_modifier_groups(std::slice::from_ref(&g), &[sel], "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }

    #[test]
    fn foreign_option_rejected() {
        let g = group(
            Uuid::nil(),
            false,
            0,
            0,
            vec![(Uuid::now_v7(), "Chips", "2.50")],
        );
        let sel = CartModifierSelection {
            group_id: Uuid::nil(),
            option_ids: vec![Uuid::now_v7()],
        };
        let err = validate_modifier_groups(std::slice::from_ref(&g), &[sel], "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }

    #[test]
    fn foreign_group_rejected() {
        let sel = CartModifierSelection {
            group_id: Uuid::now_v7(),
            option_ids: vec![],
        };
        let err = validate_modifier_groups(&[], &[sel], "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }

    #[test]
    fn min_select_enforced_when_below() {
        // min_select 2, not required: fewer than 2 selections rejected.
        let g = group(
            Uuid::nil(),
            false,
            2,
            3,
            vec![
                (Uuid::now_v7(), "Chips", "2.50"),
                (Uuid::now_v7(), "Rice", "3.00"),
            ],
        );
        let sel = CartModifierSelection {
            group_id: Uuid::nil(),
            option_ids: vec![g.options[0].id],
        };
        let err = validate_modifier_groups(std::slice::from_ref(&g), &[sel], "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }

    #[test]
    fn resolve_line_extras_rejects_foreign_product() {
        let pid = Uuid::now_v7();
        let eid = Uuid::now_v7();
        let mut catalog = std::collections::HashMap::new();
        catalog.insert(eid, (pid, "Extra sauce".to_string(), Decimal::ONE));
        let err = resolve_line_extras(&catalog, &[eid], Some(Uuid::now_v7()), "Adana").unwrap_err();
        assert!(matches!(err, CoreError::BadRequest(_)));
    }
}

// ── Wave E6: customer self-cancel ──────────────────────────────────

/// `POST /orders/{token}/cancel` — customer cancels their own order
/// (secure-token scope, no login required). `pending_payment` cancels
/// freely; `paid` cancels only before the kitchen release ping and
/// flags a refund owed (admin settles via the existing refund flows).
#[utoipa::path(post, path = "/api/v1/orders/{token}/cancel",
    responses(
        (status = 200, description = "Order cancelled"),
        (status = 400, description = "Order not cancellable (kitchen started or already finished)"),
        (status = 404, description = "Order not found"),
    )
)]
pub async fn cancel_by_token(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    match order.status.as_str() {
        "pending_payment" => {}
        "paid" => {
            // Pre-kitchen only: the releaser's ping marks the handover.
            if order.scheduled_release_notified_at.is_some() {
                return Err(CoreError::BadRequest(
                    "The kitchen has started your order — it can no longer be cancelled online"
                        .into(),
                ));
            }
        }
        other => {
            return Err(CoreError::BadRequest(format!(
                "Order cannot be cancelled: status is {other}"
            )));
        }
    }
    let needs_refund = order.status == "paid";

    let updated = state.order_repo().cancel(order.id).await?;
    let _ = state.store_credit().restore_order_credit(order.id).await;
    if let Err(e) = state.stock_service().restore_stock(order.id).await {
        tracing::warn!(error = %e, order_id = %order.id, "self-cancel: stock restore failed");
    }
    // Same-family cancellation email as the admin path.
    if let Some(sender) = state.email_sender() {
        let subject = format!("Order Cancelled - {}", updated.order_number);
        let html = format!(
            "<p>Hi {},</p><p>You've cancelled your order <strong>{}</strong>.{}</p>",
            updated.first_name,
            updated.order_number,
            if needs_refund {
                " Any payment already made will be refunded — our team will confirm within 1–2 working days."
            } else {
                ""
            }
        );
        if let Err(e) = sender.send(&updated.email, &subject, &html).await {
            tracing::warn!(error = %e, order_id = %order.id, "self-cancel email failed");
        }
    }

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "order_id": updated.id,
        "status": updated.status,
        "needs_refund": needs_refund,
    }))))
}

// ── Wave E4: customer live courier map ─────────────────────────────

/// `GET /orders/{token}/rider-location` — the assigned courier's live
/// position for the tracking page (secure-token scope). 404 until a
/// rider is assigned; the client treats that as "no courier yet".
#[utoipa::path(get, path = "/api/v1/orders/{token}/rider-location",
    responses(
        (status = 200, description = "Courier position (or courier_assigned=false)"),
        (status = 404, description = "Order not found"),
    )
)]
pub async fn rider_location_by_token(
    State(state): State<AppState>,
    Path(token): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let order = state
        .order_repo()
        .find_by_token(token)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    // Latest non-terminal assignment for the order (unique per order,
    // but cancelled/reassigned rows can exist beside a live one).
    let row: Option<(Option<Uuid>, Option<String>, Option<String>)> = sqlx::query_as(
        r"SELECT da.rider_id, da.status, rl.location::text
           FROM dispatch_assignments da
           LEFT JOIN rider_locations rl ON rl.rider_id = da.rider_id
          WHERE da.order_id = $1
            AND da.status NOT IN ('delivered', 'cancelled', 'failed')
          ORDER BY da.offered_at DESC
          LIMIT 1",
    )
    .bind(order.id)
    .fetch_optional(state.pool())
    .await
    .map_err(|e| CoreError::Internal(e.into()))?;

    let Some((rider_id, assignment_status, location)) = row else {
        return Ok(Json(ApiResponse::ok(serde_json::json!({
            "courier_assigned": false,
        }))));
    };

    // `location` is a PostGIS point text like "POINT(lng lat)".
    let (lng, lat) = location
        .as_deref()
        .and_then(parse_point_text)
        .unwrap_or((None, None));

    // ETA (Wave F6): prep remaining (pre-pickup) + travel estimate
    // (post-pickup, haversine rider→destination at 25 km/h).
    let eta_minutes = eta_for_order(&state, &order, rider_id, lat, lng).await;

    Ok(Json(ApiResponse::ok(serde_json::json!({
        "courier_assigned": true,
        "rider_id": rider_id,
        "assignment_status": assignment_status,
        "lat": lat,
        "lng": lng,
        "eta_minutes": eta_minutes,
    }))))
}

/// Haversine distance in kilometres (same formula as the ops geo
/// helpers; local copy keeps the customer route dependency-free).
#[must_use]
pub fn haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    const EARTH_KM: f64 = 6371.0;
    let (lat1r, lat2r) = (lat1.to_radians(), lat2.to_radians());
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let a = (dlat / 2.0).sin().mul_add(
        (dlat / 2.0).sin(),
        lat1r.cos() * lat2r.cos() * (dlng / 2.0).sin().powi(2),
    );
    2.0 * EARTH_KM * a.sqrt().asin()
}

/// Courier travel ETA at the nominal city speed (25 km/h). `ceil` runs
/// before the cast, so the value is integral and no truncation occurs.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
fn travel_eta_minutes(km: f64) -> i64 {
    (km / 25.0 * 60.0).ceil() as i64
}

/// ETA in minutes: prep remaining while the kitchen works, travel time
/// once the courier is moving. `None` = not enough data to be honest.
async fn eta_for_order(
    state: &AppState,
    order: &ecom_db::repositories::order_repo::OrderRow,
    rider_id: Option<Uuid>,
    rider_lat: Option<f64>,
    rider_lng: Option<f64>,
) -> Option<i64> {
    // Prep remaining: vendor prep window counts from creation (payment
    // latency ~ small for cards; counter orders start on confirm).
    let prep_minutes: i64 = match order.vendor_id {
        Some(vid) => state
            .vendor_repo()
            .get(vid)
            .await
            .ok()
            .flatten()
            .map_or(20, |v| i64::from(v.prep_minutes)),
        None => 20,
    };
    let elapsed = (chrono::Utc::now() - order.created_at).num_minutes().max(0);
    let prep_remaining = (prep_minutes - elapsed).clamp(0, prep_minutes);

    // Travel estimate needs rider position AND a destination.
    let travel = match (rider_id, rider_lat, rider_lng) {
        (Some(_), Some(rla), Some(rlo))
            if order.status == "processing" || order.status == "ready_for_collection" =>
        {
            let dest: Option<(Option<f64>, Option<f64>)> = match order.locker_site_id {
                Some(site) => sqlx::query_as("SELECT lat, lng FROM locker_sites WHERE id = $1")
                    .bind(site)
                    .fetch_optional(state.pool())
                    .await
                    .ok()
                    .flatten(),
                None => state
                    .vendor_repo()
                    .get(order.vendor_id?)
                    .await
                    .ok()
                    .flatten()
                    .map(|v| (v.lat, v.lng)),
            };
            match dest {
                Some((Some(dla), Some(dlo))) => {
                    Some(travel_eta_minutes(haversine_km(rla, rlo, dla, dlo)))
                }
                _ => None,
            }
        }
        _ => None,
    };

    match travel {
        Some(t) => Some(prep_remaining.max(1) + t),
        None if order.status == "paid" || order.status == "processing" => {
            Some(prep_remaining.max(1))
        }
        None => None,
    }
}

/// Parse `PostGIS` `POINT(lng lat)` text into `(lng, lat)` floats.
fn parse_point_text(s: &str) -> Option<(Option<f64>, Option<f64>)> {
    let inner = s.trim().strip_prefix("POINT(")?.strip_suffix(')')?;
    let (lng, lat) = inner.split_once(' ')?;
    Some((lng.trim().parse().ok(), lat.trim().parse().ok()))
}

#[cfg(test)]
mod rider_point_tests {
    use super::parse_point_text;

    #[test]
    fn parses_postgis_point_text() {
        let (lng, lat) = parse_point_text("POINT(-4.2518 55.8642)").unwrap();
        assert_eq!(lng, Some(-4.2518));
        assert_eq!(lat, Some(55.8642));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_point_text("nope").is_none());
        assert!(parse_point_text("POINT(oops)").is_none());
    }
}

#[cfg(test)]
mod eta_tests {
    use super::haversine_km;

    #[test]
    fn london_pairs_are_sane() {
        // Islington → Bloomsbury ≈ 2.5 km.
        let d = haversine_km(51.5372, -0.1043, 51.5193, -0.1286);
        assert!(d > 1.5 && d < 3.5, "unexpected distance {d}");
        // Zero distance.
        assert!(haversine_km(51.5, 0.0, 51.5, 0.0) < 1e-6);
    }
}

/// The durable idempotency fingerprint (cycle 7 iteration 3): canonical
/// under client key order, discriminating across payloads.
#[cfg(test)]
mod fingerprint_tests {
    use super::durable_fingerprint;

    #[test]
    fn key_order_is_canonical() {
        // The same logical payload, client key order flipped: raw bytes
        // differ, the typed re-serialization (and therefore the
        // fingerprint) must not.
        let a: serde_json::Value =
            serde_json::from_str(r#"{"total": 100, "currency": "GBP"}"#).unwrap();
        let b: serde_json::Value =
            serde_json::from_str(r#"{"currency": "GBP", "total": 100}"#).unwrap();
        assert_eq!(
            durable_fingerprint(&a).unwrap(),
            durable_fingerprint(&b).unwrap()
        );
    }

    #[test]
    fn different_payloads_hash_differently() {
        let a = serde_json::json!({"total": 100});
        let b = serde_json::json!({"total": 101});
        assert_ne!(
            durable_fingerprint(&a).unwrap(),
            durable_fingerprint(&b).unwrap()
        );
    }
}
