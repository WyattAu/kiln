//! Marketplace vendors: multi-restaurant support.
//!
//! One shared deployment hosts many vendors (restaurants). `products`
//! rows with `vendor_id = NULL` are first-party (operator-owned) and
//! visible everywhere by design; `VendorProduct` semantics in the
//! `ops-vendor` crate define the split math — this repo persists the
//! vendors themselves plus the commission ledger.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A marketplace vendor (restaurant).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct VendorRow {
    /// Vendor id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// URL-safe unique slug.
    pub slug: String,
    /// Logo image URL.
    pub logo_url: Option<String>,
    /// Banner/hero image URL.
    pub hero_image_url: Option<String>,
    /// Structured address (street/city/postcode/country).
    pub address: serde_json::Value,
    /// Opening hours (day/open/close rows).
    pub hours: serde_json::Value,
    /// Contact phone.
    pub phone: Option<String>,
    /// Default prep time in minutes (quotes).
    pub prep_minutes: i32,
    /// Lifecycle status (`onboarding`/`active`/`suspended`/`closed`).
    pub status: String,
    /// Platform commission percent (0..=100).
    pub commission_percent: Decimal,
    /// Latitude for map pins (NULL until geocoded).
    #[sqlx(default)]
    pub lat: Option<f64>,
    /// Longitude for map pins (NULL until geocoded).
    #[sqlx(default)]
    pub lng: Option<f64>,
    /// Free-text cuisine (Italian, Sichuan, …) for discovery cards.
    pub cuisine: Option<String>,
    /// Curated badge tags (halal, family-friendly, …).
    pub tags: Vec<String>,
    /// Onboarding time.
    pub created_at: DateTime<Utc>,
    /// Last update.
    pub updated_at: DateTime<Utc>,
    /// Average approved rating across the vendor's products (0 if unrated).
    /// Present on read paths (defaults elsewhere).
    #[sqlx(default)]
    pub avg_rating: Decimal,
    /// Approved-review count across the vendor's products.
    #[sqlx(default)]
    pub review_count: i64,
    /// Vendor runs their own delivery (Wave M3).
    #[sqlx(default)]
    pub vendor_delivers: bool,
    #[sqlx(default)]
    pub vendor_delivery_fee: Decimal,
    #[sqlx(default)]
    pub vendor_delivery_radius_km: f64,
}

/// A vendor with catalog/order aggregates for admin listings.
#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct VendorSummary {
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub vendor: VendorRow,
    /// Active product count.
    pub product_count: i64,
    /// Order count (all time).
    pub order_count: i64,
    /// Approved-review count across the vendor's products.
    pub review_count: i64,
    /// Average approved rating (0 when unrated).
    pub average_rating: Decimal,
}

/// Input for creating a vendor.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CreateVendor {
    /// Display name.
    pub name: String,
    /// URL-safe unique slug.
    pub slug: String,
    /// Logo image URL.
    pub logo_url: Option<String>,
    /// Hero image URL.
    pub hero_image_url: Option<String>,
    /// Structured address.
    pub address: Option<serde_json::Value>,
    /// Opening hours.
    pub hours: Option<serde_json::Value>,
    /// Contact phone.
    pub phone: Option<String>,
    /// Default prep time in minutes.
    pub prep_minutes: Option<i32>,
    /// Free-text cuisine.
    #[serde(default)]
    pub cuisine: Option<String>,
    /// Curated badge tags.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Latitude for map pins.
    pub lat: Option<f64>,
    /// Longitude for map pins.
    pub lng: Option<f64>,
    /// Platform commission percent.
    pub commission_percent: Option<Decimal>,
}

/// Input for updating a vendor (all fields optional).
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct UpdateVendor {
    /// Display name.
    pub name: Option<String>,
    /// Logo image URL.
    pub logo_url: Option<String>,
    /// Hero image URL.
    pub hero_image_url: Option<String>,
    /// Structured address.
    pub address: Option<serde_json::Value>,
    /// Opening hours.
    pub hours: Option<serde_json::Value>,
    /// Contact phone.
    pub phone: Option<String>,
    /// Default prep time in minutes.
    pub prep_minutes: Option<i32>,
    /// Free-text cuisine.
    #[serde(default)]
    pub cuisine: Option<String>,
    /// Curated badge tags.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Latitude for map pins.
    pub lat: Option<f64>,
    /// Longitude for map pins.
    pub lng: Option<f64>,
    /// Lifecycle status.
    pub status: Option<String>,
    /// Platform commission percent.
    pub commission_percent: Option<Decimal>,
    /// Vendor runs their own delivery (Wave M3).
    #[serde(default)]
    pub vendor_delivers: Option<bool>,
    #[serde(default)]
    pub vendor_delivery_fee: Option<Decimal>,
    #[serde(default)]
    pub vendor_delivery_radius_km: Option<f64>,
}

/// Repository for marketplace vendors + the commission ledger.
#[derive(Clone)]
pub struct VendorRepo {
    pool: PgPool,
}

impl VendorRepo {
    /// Create a repository bound to a pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List vendors (optionally filtered by status) with aggregates.
    pub async fn list(&self, status: Option<&str>) -> Result<Vec<VendorSummary>, sqlx::Error> {
        let rows: Vec<VendorSummary> = sqlx::query_as(
            r"SELECT v.id, v.name, v.slug, v.logo_url, v.hero_image_url, v.address, v.hours,
                     v.phone, v.prep_minutes, v.status, v.commission_percent,
                     v.created_at, v.updated_at, v.cuisine, v.tags,
                     (SELECT COUNT(*) FROM products p WHERE p.vendor_id = v.id AND p.is_active) AS product_count,
                     (SELECT COUNT(*) FROM orders o WHERE o.vendor_id = v.id) AS order_count,
                     (SELECT COUNT(r.id) FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = v.id AND r.is_approved = true) AS review_count,
                     COALESCE((SELECT AVG(r.rating)::numeric FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = v.id AND r.is_approved = true), 0) AS average_rating
                FROM vendors v
               WHERE ($1::text IS NULL OR v.status = $1)
               ORDER BY v.name ASC",
        )
        .bind(status)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Paginated admin listing with aggregates + total count.
    pub async fn list_paginated(
        &self,
        status: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<VendorSummary>, i64), sqlx::Error> {
        let rows: Vec<VendorSummary> = sqlx::query_as(
            r"SELECT v.id, v.name, v.slug, v.logo_url, v.hero_image_url, v.address, v.hours,
                     v.phone, v.prep_minutes, v.status, v.commission_percent,
                     v.created_at, v.updated_at, v.cuisine, v.tags,
                     (SELECT COUNT(*) FROM products p WHERE p.vendor_id = v.id AND p.is_active) AS product_count,
                     (SELECT COUNT(*) FROM orders o WHERE o.vendor_id = v.id) AS order_count,
                     (SELECT COUNT(r.id) FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = v.id AND r.is_approved = true) AS review_count,
                     COALESCE((SELECT AVG(r.rating)::numeric FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = v.id AND r.is_approved = true), 0) AS average_rating
                FROM vendors v
               WHERE ($1::text IS NULL OR v.status = $1)
               ORDER BY v.name ASC
               LIMIT $2 OFFSET $3",
        )
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM vendors WHERE ($1::text IS NULL OR status = $1)")
                .bind(status)
                .fetch_one(&self.pool)
                .await?;
        Ok((rows, total.0))
    }

    /// Fetch a vendor by id.
    pub async fn get(&self, id: Uuid) -> Result<Option<VendorRow>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT id, name, slug, logo_url, hero_image_url, address, hours,
                     phone, prep_minutes, status, commission_percent,
                     created_at, updated_at, lat, lng, cuisine, tags,
                         vendor_delivers, vendor_delivery_fee, vendor_delivery_radius_km,
                     COALESCE((SELECT AVG(r.rating)::numeric FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = vendors.id AND r.is_approved = true), 0) AS avg_rating,
                     (SELECT COUNT(r.id) FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = vendors.id AND r.is_approved = true) AS review_count
               FROM vendors WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Fetch a vendor by slug (public discovery path).
    pub async fn by_slug(&self, slug: &str) -> Result<Option<VendorRow>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT id, name, slug, logo_url, hero_image_url, address, hours,
                     phone, prep_minutes, status, commission_percent,
                     created_at, updated_at, lat, lng, cuisine, tags,
                         vendor_delivers, vendor_delivery_fee, vendor_delivery_radius_km,
                     COALESCE((SELECT AVG(r.rating)::numeric FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = vendors.id AND r.is_approved = true), 0) AS avg_rating,
                     (SELECT COUNT(r.id) FROM product_reviews r JOIN products p2 ON p2.id = r.product_id WHERE p2.vendor_id = vendors.id AND r.is_approved = true) AS review_count
               FROM vendors WHERE slug = $1",
        )
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert a vendor.
    pub async fn create(&self, input: &CreateVendor) -> Result<VendorRow, sqlx::Error> {
        sqlx::query_as(
            r"INSERT INTO vendors (name, slug, logo_url, hero_image_url, address,
                                  hours, phone, prep_minutes, commission_percent,
                                  cuisine, tags)
               VALUES ($1, $2, $3, $4,
                       COALESCE($5, '{}'::jsonb), COALESCE($6, '[]'::jsonb),
                       $7, COALESCE($8, 15), COALESCE($9, 0),
                       $10, COALESCE($11, '{}'))
               RETURNING id, name, slug, logo_url, hero_image_url, address, hours,
                         phone, prep_minutes, status, commission_percent,
                         created_at, updated_at, cuisine, tags",
        )
        .bind(&input.name)
        .bind(&input.slug)
        .bind(&input.logo_url)
        .bind(&input.hero_image_url)
        .bind(&input.address)
        .bind(&input.hours)
        .bind(&input.phone)
        .bind(input.prep_minutes)
        .bind(input.commission_percent)
        .bind(&input.cuisine)
        .bind(input.tags.as_deref().unwrap_or(&[]))
        .fetch_one(&self.pool)
        .await
    }

    /// Patch a vendor.
    pub async fn update(&self, id: Uuid, input: &UpdateVendor) -> Result<VendorRow, sqlx::Error> {
        sqlx::query_as(
            r"UPDATE vendors
                 SET name = COALESCE($2, name),
                     logo_url = COALESCE($3, logo_url),
                     hero_image_url = COALESCE($4, hero_image_url),
                     address = COALESCE($5, address),
                     hours = COALESCE($6, hours),
                     phone = COALESCE($7, phone),
                     prep_minutes = COALESCE($8, prep_minutes),
                     status = COALESCE($9, status),
                     commission_percent = COALESCE($10, commission_percent),
                     lat = COALESCE($11, lat),
                     lng = COALESCE($12, lng),
                     cuisine = COALESCE($13, cuisine),
                     tags = COALESCE($14, tags),
                     vendor_delivers = COALESCE($15, vendor_delivers),
                     vendor_delivery_fee = COALESCE($16, vendor_delivery_fee),
                     vendor_delivery_radius_km = COALESCE($17, vendor_delivery_radius_km),
                     updated_at = now()
               WHERE id = $1
               RETURNING id, name, slug, logo_url, hero_image_url, address, hours,
                         phone, prep_minutes, status, commission_percent,
                         created_at, updated_at, lat, lng, cuisine, tags,
                         vendor_delivers, vendor_delivery_fee, vendor_delivery_radius_km,
                         vendor_delivers, vendor_delivery_fee, vendor_delivery_radius_km",
        )
        .bind(id)
        .bind(&input.name)
        .bind(&input.logo_url)
        .bind(&input.hero_image_url)
        .bind(&input.address)
        .bind(&input.hours)
        .bind(&input.phone)
        .bind(input.prep_minutes)
        .bind(&input.status)
        .bind(input.commission_percent)
        .bind(input.lat)
        .bind(input.lng)
        .bind(&input.cuisine)
        .bind(input.tags.as_deref().unwrap_or(&[]))
        .bind(input.vendor_delivers)
        .bind(input.vendor_delivery_fee)
        .bind(input.vendor_delivery_radius_km)
        .fetch_one(&self.pool)
        .await
    }

    /// Record a commission split for a settled order (idempotent per order).
    pub async fn record_commission(
        &self,
        order_id: Uuid,
        vendor_id: Uuid,
        subtotal: Decimal,
        commission_percent: Decimal,
        commission_amount: Decimal,
        vendor_amount: Decimal,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO vendor_commission_entries
                 (order_id, vendor_id, subtotal, commission_percent,
                  commission_amount, vendor_amount)
               VALUES ($1, $2, $3, $4, $5, $6)
               ON CONFLICT (order_id) DO NOTHING",
        )
        .bind(order_id)
        .bind(vendor_id)
        .bind(subtotal)
        .bind(commission_percent)
        .bind(commission_amount)
        .bind(vendor_amount)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetch per-order commission context for the payment pipeline:
    /// `(vendor_id, order subtotal, vendor's commission rate)`.
    ///
    /// Returns `None` for operator-direct orders (no vendor) or when the
    /// vendor row no longer exists — both cases skip ledger recording.
    pub async fn commission_context(
        &self,
        order_id: Uuid,
    ) -> Result<Option<(Uuid, Decimal, Decimal)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, Decimal, Decimal)>(
            r"SELECT o.vendor_id, o.subtotal, v.commission_percent
               FROM orders o
               JOIN vendors v ON v.id = o.vendor_id
              WHERE o.id = $1",
        )
        .bind(order_id)
        .fetch_optional(&self.pool)
        .await
    }
}
