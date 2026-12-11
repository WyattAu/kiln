//! Tier pricing calculation route.
//!
//! `POST /api/v1/orders/calculate-tier-pricing` — calculates bulk discount
//! for a cart based on product tier pricing rules.

#![allow(clippy::doc_markdown)]

use axum::Json;
use axum::extract::State;
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct TierPricingRequest {
    pub items: Vec<TierItem>,
}

#[derive(Debug, Deserialize)]
pub struct TierItem {
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub quantity: i32,
    pub base_price: Decimal,
}

#[derive(Debug, Serialize)]
pub struct TierPricingResponse {
    pub items: Vec<TierPricedItem>,
    pub original_subtotal: Decimal,
    pub discounted_subtotal: Decimal,
    pub total_savings: Decimal,
}

#[derive(Debug, Serialize)]
pub struct TierPricedItem {
    pub variant_id: Uuid,
    pub quantity: i32,
    pub original_price: Decimal,
    pub discounted_price: Decimal,
    pub discount_percent: Decimal,
    pub savings: Decimal,
}

/// POST /api/v1/orders/calculate-tier-pricing
pub async fn calculate_tier_pricing(
    State(state): State<AppState>,
    Json(body): Json<TierPricingRequest>,
) -> Result<Json<ApiResponse<TierPricingResponse>>, CoreError> {
    let mut priced_items = Vec::with_capacity(body.items.len());
    let mut original_subtotal = Decimal::ZERO;
    let mut discounted_subtotal = Decimal::ZERO;

    for item in &body.items {
        let mut discounted_price = item.base_price;
        let mut discount_percent = Decimal::ZERO;

        // Check for tier pricing on this product
        if let Ok(tiers) = state.tier_pricing().list_for_product(item.product_id).await {
            // Find the best applicable tier
            for tier in &tiers {
                let qualifies = item.quantity >= tier.min_quantity
                    && tier.max_quantity.is_none_or(|max| item.quantity <= max);
                if qualifies && tier.discount_percent > discount_percent {
                    discount_percent = tier.discount_percent;
                }
            }

            if discount_percent > Decimal::ZERO {
                discounted_price =
                    item.base_price * (Decimal::from(100) - discount_percent) / Decimal::from(100);
            }
        }

        let line_original = item.base_price * Decimal::from(item.quantity);
        let line_discounted = discounted_price * Decimal::from(item.quantity);
        original_subtotal += line_original;
        discounted_subtotal += line_discounted;

        priced_items.push(TierPricedItem {
            variant_id: item.variant_id,
            quantity: item.quantity,
            original_price: item.base_price,
            discounted_price,
            discount_percent,
            savings: line_original - line_discounted,
        });
    }

    let total_savings = original_subtotal - discounted_subtotal;

    Ok(Json(ApiResponse::ok(TierPricingResponse {
        items: priced_items,
        original_subtotal,
        discounted_subtotal,
        total_savings,
    })))
}
