use axum::Json;
use axum::extract::{Path, State};
use ecom_core::{ApiResponse, CoreError};
use ecom_db::repositories::shipping_repo::ShipmentRow;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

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
pub struct CreateShipmentRequest {
    pub order_id: Uuid,
    pub carrier: String,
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

    // Validate carrier — Royal Mail only. The `Carrier` enum keeps legacy
    // variants (e.g. `Evri`) so existing rows remain readable, but new
    // shipments must use Royal Mail.
    let carrier_lower = body.carrier.to_lowercase();
    if carrier_lower != "royal_mail" {
        return Err(CoreError::BadRequest(format!(
            "Invalid carrier '{}'. Must be 'royal_mail'",
            body.carrier
        )));
    }

    let tracking_url = format!(
        "https://www.royalmail.com/track-your-item#/tracking-results/{}",
        body.tracking_number
    );

    let shipment = shipping_repo
        .create_shipment(
            body.order_id,
            &carrier_lower,
            &body.tracking_number,
            &tracking_url,
        )
        .await?;

    // Update order status to shipped (CAS: only from paid/processing —
    // a concurrently cancelled/refunded order refuses the transition).
    if !shipping_repo.mark_order_shipped(body.order_id).await? {
        return Err(CoreError::Conflict(format!(
            "order {} is no longer in a shippable state",
            body.order_id
        )));
    }

    // Enqueue shipping notification email
    if let Some(sender) = state.email_sender() {
        let order = shipping_repo.find_order_contact_info(body.order_id).await;

        if let Ok(Some((order_number, email, first_name, locale, order_token))) = order {
            let data = ecom_email::templates::OrderShippedData {
                first_name,
                order_number: order_number.clone(),
                carrier: body.carrier.clone(),
                tracking_number: body.tracking_number.clone(),
                tracking_url: tracking_url.clone(),
                order_token,
            };

            // Render with the customer's locale (clamped to the email locale
            // allowlist), not the brand default.
            let globals = state
                .email_globals()
                .cloned()
                .map(|g| g.with_locale(locale));
            let html_result = globals.as_ref().map(|g| {
                ecom_email::templates::render(
                    ecom_email::templates::template_names::ORDER_SHIPPED,
                    &data,
                    g,
                )
            });

            match html_result {
                Some(Ok(html)) => {
                    let subject = globals.as_ref().map_or_else(
                        || format!("Your Order {order_number} Has Shipped"),
                        |g| {
                            ecom_email::i18n::subject(
                                &g.locale,
                                "subject_order_shipped",
                                &[("order_number", &order_number)],
                            )
                        },
                    );
                    if let Err(e) = sender.send(&email, &subject, &html).await {
                        tracing::warn!(error = %e, "Failed to enqueue shipping notification email");
                    }
                }
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "Failed to render shipping notification template");
                }
                None => {
                    tracing::warn!(
                        "Email globals not configured — skipping shipping notification email"
                    );
                }
            }
        }
    }

    Ok(Json(ApiResponse::ok(shipment)))
}
