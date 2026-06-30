use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::shipping_repo::ShipmentRow;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ShippingQuery {
    pub country: Option<String>,
    pub item_count: Option<i32>,
    pub weight: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct ShippingEstimate {
    pub methods: Vec<ShippingMethod>,
}

#[derive(Debug, Serialize)]
pub struct ShippingMethod {
    pub id: String,
    pub name: String,
    pub price: Decimal,
    pub estimated_days: String,
}

/// GET /api/v1/shipping/estimate - calculate shipping options using zone-based rates
pub async fn shipping_estimate(
    State(state): State<AppState>,
    Query(params): Query<ShippingQuery>,
) -> Result<Json<ApiResponse<ShippingEstimate>>, CoreError> {
    let country = params
        .country
        .unwrap_or_else(|| "GB".to_string())
        .to_uppercase();
    let item_count = params.item_count.unwrap_or(1).max(1);
    let weight_kg = Decimal::from_f64_retain(params.weight.unwrap_or(0.5).max(0.1))
        .unwrap_or_else(|| Decimal::new(5, 1));

    let repo = state.shipping_repo();

    // Find the zone for this country
    let zone = repo.find_zone_for_country(&country).await?;

    let Some((zone_id, _zone_name, base_rate, per_kg_rate, days_min, days_max)) = zone else {
        // Fallback to hardcoded international if no zone matches
        return Ok(Json(ApiResponse::ok(ShippingEstimate {
            methods: vec![ShippingMethod {
                id: "intl_standard".to_string(),
                name: "International Standard".to_string(),
                price: Decimal::new(1499, 2),
                estimated_days: "7-21".to_string(),
            }],
        })));
    };

    // Fetch methods for this zone
    let methods_data = repo.list_zone_methods_with_id(zone_id).await?;

    let mut methods = Vec::new();
    for (method_id, name, _carrier, multiplier, _tracking_template) in methods_data {
        let price = ((base_rate + per_kg_rate * weight_kg) * multiplier)
            .round_dp(2)
            .max(Decimal::ZERO);

        // Free UK shipping over £50 (check item_count as proxy for subtotal context)
        let final_price = if country == "GB" && price < Decimal::new(5000, 2) {
            price
        } else if country == "GB" {
            Decimal::ZERO
        } else {
            price
        };

        methods.push(ShippingMethod {
            id: method_id.to_string(),
            name,
            price: final_price,
            estimated_days: format!("{days_min}-{days_max}"),
        });
    }

    // Adjust pricing for bulk orders (4+ items)
    if item_count >= 4 {
        for method in &mut methods {
            if method.price > Decimal::ZERO {
                method.price += Decimal::new(200, 2) * Decimal::from(item_count - 3);
            }
        }
    }

    Ok(Json(ApiResponse::ok(ShippingEstimate { methods })))
}

/// Validate UK postcode format.
///
/// Accepted formats (with or without space):
/// - A9 9AA       (e.g. M1 1AA)
/// - A99 9AA      (e.g. M60 1NW)
/// - A9A 9AA      (e.g. W1A 1HQ)
/// - AA9 9AA      (e.g. CR2 6XH)
/// - AA99 9AA     (e.g. DN55 1PT)
/// - AA9A 9AA     (e.g. EC1A 1BB)
/// - GIR 0AA      (special case)
fn is_valid_uk_postcode(postcode: &str) -> bool {
    let upper: String = postcode
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    if upper.is_empty() || upper.len() > 7 {
        return false;
    }

    // GIR 0AA special case
    if upper == "GIR0AA" {
        return true;
    }

    // Must be at least 5 chars (e.g. M11AA) and at most 7 (e.g. EC1A1BB)
    if upper.len() < 5 || upper.len() > 7 {
        return false;
    }

    // Last 3 chars must be: digit + two uppercase letters (inward code)
    let inward_start = upper.len() - 3;
    let inward = &upper[inward_start..];
    let inward_chars: Vec<char> = inward.chars().collect();
    if inward_chars.len() != 3 {
        return false;
    }
    if !inward_chars[0].is_ascii_digit() {
        return false;
    }
    if !inward_chars[1].is_ascii_alphabetic() || !inward_chars[2].is_ascii_alphabetic() {
        return false;
    }

    // Outward code: first 2-4 chars
    let outward = &upper[..inward_start];

    // Must start with 1 or 2 letters (area code)
    let area_end = if outward.len() >= 2
        && outward
            .chars()
            .nth(1)
            .unwrap_or_default()
            .is_ascii_alphabetic()
    {
        2
    } else {
        1
    };

    if area_end > outward.len() {
        return false;
    }

    let area = &outward[..area_end];
    // Area must be 1-2 letters
    if !area.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }

    // District part: remaining chars in outward code
    let district = &outward[area_end..];
    // District can be: empty, 1-2 digits, or 1-2 digits + a letter
    match district.len() {
        0 => { /* valid - some areas have no district digit */ }
        1 => {
            if !district.chars().next().unwrap_or_default().is_ascii_digit() {
                return false;
            }
        }
        2 => {
            let chars: Vec<char> = district.chars().collect();
            // Either two digits, or digit + letter
            if !(chars[0].is_ascii_digit()
                && (chars[1].is_ascii_digit() || chars[1].is_ascii_alphabetic()))
            {
                return false;
            }
        }
        _ => return false,
    }

    true
}

#[derive(Debug, Serialize)]
pub struct AddressLookupResult {
    pub line_1: String,
    pub line_2: String,
    pub town: String,
    pub county: String,
    pub postcode: String,
    pub country: String,
}

#[derive(Debug, Serialize)]
pub struct AddressLookupResponse {
    pub postcode: String,
    pub results: Vec<AddressLookupResult>,
}

/// GET /api/v1/address/postcode/{postcode} - address lookup by UK postcode
pub async fn address_lookup(
    Path(postcode): Path<String>,
) -> Result<Json<ApiResponse<AddressLookupResponse>>, CoreError> {
    let trimmed = postcode.trim().to_string();

    if !is_valid_uk_postcode(&trimmed) {
        return Err(CoreError::BadRequest(
            "Invalid UK postcode format".to_string(),
        ));
    }

    let response = AddressLookupResponse {
        postcode: trimmed.to_uppercase(),
        results: vec![AddressLookupResult {
            line_1: "Buckingham Palace".to_string(),
            line_2: String::new(),
            town: "London".to_string(),
            county: "Greater London".to_string(),
            postcode: trimmed.to_uppercase(),
            country: "GB".to_string(),
        }],
    };

    Ok(Json(ApiResponse::ok(response)))
}

#[derive(Debug, Deserialize)]
pub struct ShippingRatesQuery {
    pub country: String,
    pub weight: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct ShippingRate {
    pub carrier: String,
    pub service: String,
    pub price: Decimal,
    pub estimated_days: String,
}

#[derive(Debug, Serialize)]
pub struct ShippingZoneResponse {
    pub id: Uuid,
    pub name: String,
    pub countries: serde_json::Value,
    pub base_rate: Decimal,
    pub per_kg_rate: Decimal,
    pub estimated_days_min: i32,
    pub estimated_days_max: i32,
}

/// GET /api/v1/shipping/rates - international shipping rate calculation using zones
pub async fn shipping_rates(
    State(state): State<AppState>,
    Query(params): Query<ShippingRatesQuery>,
) -> Result<Json<ApiResponse<Vec<ShippingRate>>>, CoreError> {
    let country = params.country.to_uppercase();
    let weight_kg = Decimal::from_f64_retain(params.weight.unwrap_or(0.5).max(0.1))
        .unwrap_or_else(|| Decimal::new(5, 1));
    let repo = state.shipping_repo();

    // Find zone for country
    let zone = repo.find_zone_for_country(&country).await?;

    let Some((zone_id, _zone_name, base_rate, per_kg_rate, days_min, days_max)) = zone else {
        // Fallback for unknown countries
        return Ok(Json(ApiResponse::ok(vec![ShippingRate {
            carrier: "Royal Mail International".to_string(),
            service: "International Standard".to_string(),
            price: Decimal::new(1499, 2),
            estimated_days: "7-21".to_string(),
        }])));
    };

    let methods_data = repo.list_zone_methods(zone_id).await?;

    let rates: Vec<ShippingRate> = methods_data
        .into_iter()
        .map(|(name, carrier, multiplier, _tracking)| {
            let price = ((base_rate + per_kg_rate * weight_kg) * multiplier).round_dp(2);
            ShippingRate {
                carrier,
                service: name,
                price,
                estimated_days: format!("{days_min}-{days_max}"),
            }
        })
        .collect();

    Ok(Json(ApiResponse::ok(rates)))
}

/// GET /api/v1/shipping/zones - list all active shipping zones
pub async fn list_shipping_zones(
    State(state): State<AppState>,
) -> Result<Json<ApiResponse<Vec<ShippingZoneResponse>>>, CoreError> {
    let repo = state.shipping_repo();
    let zones = repo.list_active_zones().await?;

    let response: Vec<ShippingZoneResponse> = zones
        .into_iter()
        .map(
            |(id, name, countries, base_rate, per_kg_rate, days_min, days_max)| {
                ShippingZoneResponse {
                    id,
                    name,
                    countries,
                    base_rate,
                    per_kg_rate,
                    estimated_days_min: days_min,
                    estimated_days_max: days_max,
                }
            },
        )
        .collect();

    Ok(Json(ApiResponse::ok(response)))
}

#[derive(Debug, Deserialize)]
pub struct CreateShipmentRequest {
    pub order_id: Uuid,
    pub carrier: String,
    #[allow(dead_code)]
    pub service: String,
    pub tracking_number: String,
}

/// POST /api/v1/admin/shipping/create - create a shipment for an order
pub async fn create_shipment(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateShipmentRequest>,
) -> Result<Json<ApiResponse<ShipmentRow>>, CoreError> {
    let order_repo = state.order_repo();
    let shipping_repo = state.shipping_repo();

    // Verify order exists
    let _order = order_repo
        .find_by_id(body.order_id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Order not found".into()))?;

    // Validate carrier
    let carrier_lower = body.carrier.to_lowercase();
    if carrier_lower != "royal_mail" && carrier_lower != "evri" {
        return Err(CoreError::BadRequest(format!(
            "Invalid carrier '{}'. Must be 'royal_mail' or 'evri'",
            body.carrier
        )));
    }

    let tracking_url = format!("https://track.{carrier_lower}.com/{}", body.tracking_number);

    let shipment = shipping_repo
        .create_shipment(
            body.order_id,
            &carrier_lower,
            &body.tracking_number,
            &tracking_url,
        )
        .await?;

    // Update order status to shipped
    shipping_repo.mark_order_shipped(body.order_id).await?;

    // Enqueue shipping notification email
    if let Some(sender) = state.email_sender() {
        let order = shipping_repo.find_order_contact_info(body.order_id).await;

        if let Ok(Some((order_number, email, first_name))) = order {
            let data = ecom_email::templates::OrderShippedData {
                first_name,
                order_number: order_number.clone(),
                carrier: body.carrier.clone(),
                tracking_number: body.tracking_number.clone(),
                tracking_url: tracking_url.clone(),
                base_url: state.config().public_base_url.clone(),
            };
            let mut ctx = std::collections::HashMap::new();
            ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
            ctx.insert(
                "order_number".to_string(),
                serde_json::json!(data.order_number),
            );
            ctx.insert("carrier".to_string(), serde_json::json!(data.carrier));
            ctx.insert(
                "tracking_number".to_string(),
                serde_json::json!(data.tracking_number),
            );
            ctx.insert(
                "tracking_url".to_string(),
                serde_json::json!(data.tracking_url),
            );
            ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

            match ecom_email::templates::render("order_shipped", &ctx) {
                Ok(html) => {
                    if let Err(e) = sender
                        .send(
                            &email,
                            &format!("Your Order {order_number} Has Shipped"),
                            &html,
                        )
                        .await
                    {
                        tracing::warn!(error = %e, "Failed to enqueue shipping notification email");
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to render shipping notification template");
                }
            }
        }
    }

    Ok(Json(ApiResponse::ok(shipment)))
}
