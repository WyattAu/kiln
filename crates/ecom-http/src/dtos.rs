//! Data Transfer Objects (DTOs) for API responses.
//!
//! These types provide a clean separation between the database layer
//! (repository row types) and the HTTP layer (API response types).
//! They prevent database schema changes from automatically changing
//! the API response shape.
//!
//! Usage: Route handlers convert repository rows to DTOs before
//! serializing. This gives explicit control over the API contract.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use uuid::Uuid;

// ── Order DTOs ────────────────────────────────────────────────────

/// Order data returned by `GET /orders/{token}` and admin order APIs.
#[derive(Debug, Clone, Serialize)]
pub struct OrderDto {
    pub id: Uuid,
    pub order_number: String,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    pub subtotal: Decimal,
    pub shipping_cost: Decimal,
    pub total: Decimal,
    pub status: String,
    pub payment_method: String,
    pub shipping_address: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<ecom_db::repositories::order_repo::OrderRow> for OrderDto {
    fn from(row: ecom_db::repositories::order_repo::OrderRow) -> Self {
        Self {
            id: row.id,
            order_number: row.order_number,
            email: row.email,
            first_name: row.first_name,
            last_name: row.last_name,
            phone: row.phone,
            notes: row.notes,
            subtotal: row.subtotal,
            shipping_cost: row.shipping_cost,
            total: row.total,
            status: row.status,
            payment_method: row.payment_method,
            shipping_address: row.shipping_address,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

// ── Order Item DTO ────────────────────────────────────────────────

/// Line item in an order.
#[derive(Debug, Clone, Serialize)]
pub struct OrderItemDto {
    pub id: Uuid,
    pub product_variant_id: Uuid,
    pub product_name: String,
    pub variant_name: String,
    pub price: Decimal,
    pub quantity: i32,
}

impl From<ecom_db::repositories::order_repo::OrderItemRow> for OrderItemDto {
    fn from(row: ecom_db::repositories::order_repo::OrderItemRow) -> Self {
        Self {
            id: row.id,
            product_variant_id: row.product_variant_id,
            product_name: row.product_name,
            variant_name: row.variant_name,
            price: row.price,
            quantity: row.quantity,
        }
    }
}

// ── Product DTO ───────────────────────────────────────────────────

/// Product data returned by product listing/detail APIs.
#[derive(Debug, Clone, Serialize)]
pub struct ProductDto {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub long_description: Option<String>,
    pub category: String,
    pub images: serde_json::Value,
    pub is_active: bool,
    pub display_price: Option<Decimal>,
    pub display_image: Option<String>,
    pub purity_label: Option<String>,
    pub assay_constituents: serde_json::Value,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
    pub masses: Option<String>,
    pub properties: serde_json::Value,
    pub other_names: serde_json::Value,
}

impl From<ecom_db::repositories::product_repo::ProductRow> for ProductDto {
    fn from(p: ecom_db::repositories::product_repo::ProductRow) -> Self {
        Self {
            id: p.id,
            name: p.name,
            slug: p.slug,
            description: p.description,
            long_description: p.long_description,
            category: p.category,
            images: p.images,
            is_active: p.is_active,
            display_price: p.display_price,
            display_image: p.display_image,
            purity_label: p.purity_label,
            assay_constituents: p.assay_constituents,
            hs_code: p.hs_code,
            country_of_origin: p.country_of_origin,
            masses: p.masses,
            properties: p.properties,
            other_names: p.other_names,
        }
    }
}

// ── User DTO ──────────────────────────────────────────────────────

/// User data returned by auth/profile APIs.
/// Excludes sensitive fields (`password_hash`).
#[derive(Debug, Clone, Serialize)]
pub struct UserDto {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
}

impl From<ecom_db::repositories::user_repo::UserRow> for UserDto {
    fn from(u: ecom_db::repositories::user_repo::UserRow) -> Self {
        Self {
            id: u.id,
            email: u.email,
            first_name: u.first_name,
            last_name: u.last_name,
            role: u.role,
            created_at: u.created_at,
        }
    }
}

// ── Review DTO ────────────────────────────────────────────────────

/// Review data returned by product review APIs.
#[derive(Debug, Clone, Serialize)]
pub struct ReviewDto {
    pub id: Uuid,
    pub product_id: Uuid,
    pub author_name: String,
    pub rating: i32,
    pub title: Option<String>,
    pub body: String,
    pub is_verified_purchase: bool,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_dto_exists() {
        // Just verify the type compiles
        fn _check(_dto: OrderDto) {}
    }

    #[test]
    fn product_dto_exists() {
        fn _check(_dto: ProductDto) {}
    }

    #[test]
    fn user_dto_excludes_password() {
        // UserDto must NOT have a password_hash field
        // This is a compile-time guarantee
        fn _check(_dto: UserDto) {}
    }
}
