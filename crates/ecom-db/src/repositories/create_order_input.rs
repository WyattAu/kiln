//! Input parameter object for order creation.
//!
//! Replaces the 15-argument `create_order_with_items` signature with
//! a single structured input, improving readability and maintainability.

use rust_decimal::Decimal;
use uuid::Uuid;

/// All data needed to create an order with items in a single transaction.
#[derive(Debug, Clone)]
pub struct CreateOrderInput<'a> {
    /// Human-readable order number (e.g., "KP-20260706-1234").
    pub order_number: &'a str,
    /// Customer email address.
    pub email: &'a str,
    /// Customer first name.
    pub first_name: &'a str,
    /// Customer last name.
    pub last_name: &'a str,
    /// Customer phone number (optional).
    pub phone: Option<&'a str>,
    /// Order notes (optional).
    pub notes: Option<&'a str>,
    /// Sum of item prices before shipping.
    pub subtotal: Decimal,
    /// Shipping cost.
    pub shipping_cost: Decimal,
    /// Total order value (subtotal + shipping).
    pub total: Decimal,
    /// Secure token for order access (used in URLs).
    pub secure_token: Uuid,
    /// Shipping address as JSON.
    pub shipping_address: Option<&'a serde_json::Value>,
    /// Billing address as JSON.
    pub billing_address: Option<&'a serde_json::Value>,
    /// Authenticated user ID (if logged in).
    pub user_id: Option<Uuid>,
    /// Payment method selected at checkout.
    pub payment_method: &'a str,
    /// Order line items: `(variant_id, product_name, variant_name, price, quantity)`.
    pub items: &'a [(Uuid, &'a str, &'a str, Decimal, i32)],
}
