use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the products table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ProductRow {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub images: serde_json::Value,
    pub is_active: bool,
    pub popularity_rank: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub long_description: Option<String>,
    pub category: String,
    pub other_names: serde_json::Value,
    pub hidden_names: serde_json::Value,
    pub properties: serde_json::Value,
    pub min_price: Decimal,
    pub purity_label: Option<String>,
    /// Product-level purity and Janoshik verification rows.
    pub assay_constituents: serde_json::Value,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
    /// Auto-computed: image of the highest-mass variant (or NULL).
    pub display_image: Option<String>,
    /// Auto-computed: price of the lowest-mass variant (or NULL).
    pub display_price: Option<Decimal>,
    /// Auto-computed: compare-at ("was") price of the lowest-mass active variant (or NULL).
    pub compare_at_price: Option<Decimal>,
    /// Auto-computed: comma-separated distinct mass values sorted ascending (or NULL).
    pub masses: Option<String>,
    /// Owning marketplace vendor (NULL = operator/first-party product).
    pub vendor_id: Option<Uuid>,
}

/// Slim variant of [`ProductRow`] used by the public listing endpoints
/// (`GET /api/v1/products` and `GET /api/v1/products/search`).
///
/// Drops the heavy `long_description`, `properties`, `other_names`,
/// `hidden_names`, `hs_code`, `country_of_origin`, `purity_label`,
/// `is_active`, `created_at`, and `updated_at` columns that the
/// homepage and catalog grids do not render. Keeps `description`
/// (the short blurb on each card), `images`, `display_image`,
/// `display_price`, and `masses`, plus the row keys the cards sort by
/// (`popularity_rank`) and the price/lookup fields the listing UIs
/// apply on hover/link. `ProductRow` remains canonical for the slug
/// detail endpoint and admin views.
///
/// Estimated saving: ~1 KB per row, ~12 KB on a 12-card homepage feed,
/// ~20 KB on a 20-card catalog page. With the new
/// `idx_products_active_popularity_asc_nulls_last` index this query
/// becomes an index-only read (rows slightly more expensive than a
/// heap fetch because of the leading `is_active` filter, but no
/// sort step).
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ProductListItem {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub images: serde_json::Value,
    pub is_active: bool,
    pub popularity_rank: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub category: String,
    pub min_price: Decimal,
    pub display_image: Option<String>,
    pub display_price: Option<Decimal>,
    pub compare_at_price: Option<Decimal>,
    pub masses: Option<String>,
    /// Owning vendor (NULL = first-party / operator-owned, visible everywhere).
    #[sqlx(default)]
    pub vendor_id: Option<Uuid>,
    /// Aggregate rating from approved reviews (NULL = no reviews).
    #[sqlx(default)]
    pub avg_rating: Option<rust_decimal::Decimal>,
    /// Count of approved reviews.
    #[sqlx(default)]
    pub review_count: i64,
    /// Active variant summaries (id/name/price) for cart construction.
    /// Populated by a second batched query in listing endpoints; empty
    /// when a product has no active variants.
    #[sqlx(skip)]
    #[serde(default)]
    pub variants: Vec<VariantSummary>,
    /// Paid extras offered for this product (active only, sorted).
    /// Populated post-query by `attach_extras` (like variants).
    #[sqlx(skip)]
    #[serde(default)]
    pub extras: Vec<ExtraSummary>,
    /// Structured modifier groups offered for this product (active
    /// only, sorted; each carries its active options). Populated
    /// post-query by `attach_modifier_groups`.
    #[sqlx(skip)]
    #[serde(default)]
    pub modifier_groups: Vec<ModifierGroupSummary>,
}

/// Slim variant projection for listing payloads — everything a cart
/// needs to reference a purchasable line (the GUI sends `id` as
/// `variant_id` on `POST /orders`).
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct VariantSummary {
    pub id: Uuid,
    pub name: String,
    pub price: Decimal,
    pub is_vegetarian: Option<bool>,
    pub is_vegan: Option<bool>,
    pub is_halal: Option<bool>,
    pub is_gluten_free: Option<bool>,
    pub allergens: Option<Vec<String>>,
    /// Live 86 state from `menu_item_ops` (missing row = available).
    pub sold_out: bool,
}

/// Paid extra offered alongside a product's variants.
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ExtraSummary {
    pub id: Uuid,
    pub name: String,
    pub price: Decimal,
}

/// A selectable option inside a modifier group ("Chips +£2.50").
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ModifierOptionSummary {
    pub id: Uuid,
    pub name: String,
    /// Added to the line unit price when selected.
    pub price_delta: Decimal,
}

/// A modifier group ("Choose a side", required, pick 1) with its
/// options. `max_select = 0` means unlimited.
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModifierGroupSummary {
    pub id: Uuid,
    /// Owning product — lets order validation scope selections to the
    /// line's product.
    pub product_id: Uuid,
    pub name: String,
    pub required: bool,
    pub min_select: i32,
    pub max_select: i32,
    pub options: Vec<ModifierOptionSummary>,
}

/// Raw group row for batched queries (options stitched in memory).
#[derive(Debug, sqlx::FromRow)]
struct ModifierGroupRow {
    id: Uuid,
    product_id: Uuid,
    name: String,
    required: bool,
    min_select: i32,
    max_select: i32,
}

/// Raw option row for batched queries.
#[derive(Debug, sqlx::FromRow)]
struct ModifierOptionRow {
    id: Uuid,
    group_id: Uuid,
    name: String,
    price_delta: Decimal,
}

/// Admin payload for updating a modifier group.
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[derive(Debug, Clone, Deserialize)]
pub struct ModifierGroupUpdate {
    pub name: String,
    pub required: bool,
    pub min_select: i32,
    /// 0 = unlimited.
    pub max_select: i32,
    pub sort: i32,
    pub is_active: bool,
}

/// A product search result with a relevance score.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SearchResult {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub images: serde_json::Value,
    pub is_active: bool,
    pub popularity_rank: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub long_description: Option<String>,
    pub category: String,
    pub other_names: serde_json::Value,
    pub hidden_names: serde_json::Value,
    pub properties: serde_json::Value,
    pub min_price: Decimal,
    pub purity_label: Option<String>,
    pub assay_constituents: serde_json::Value,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
    pub display_image: Option<String>,
    pub display_price: Option<Decimal>,
    pub masses: Option<String>,
    pub relevance_score: f64,
}

/// A search suggestion result for autocomplete.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SearchSuggestion {
    pub name: String,
    pub slug: String,
    pub category: String,
    #[sqlx(rename = "sim")]
    pub similarity: f64,
}

/// Database row for the `product_variants` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct VariantRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub name: String,
    pub sku: String,
    pub price: Decimal,
    /// Original ("was") price shown struck-through when on sale (or NULL).
    pub compare_at_price: Option<Decimal>,
    pub stock: i32,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub mass: Option<i16>,
    pub image_url: Option<String>,
    /// Dietary flags for menu badges.
    pub is_vegetarian: Option<bool>,
    /// Dietary flags for menu badges.
    pub is_vegan: Option<bool>,
    /// Dietary flags for menu badges.
    pub is_halal: Option<bool>,
    /// Dietary flags for menu badges.
    pub is_gluten_free: Option<bool>,
    /// Allergen list for menu display.
    pub allergens: Option<Vec<String>>,
}

/// Product with its variants.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductWithVariants {
    pub product: ProductRow,
    pub variants: Vec<VariantRow>,
}

/// Input for creating a product.
#[derive(Debug, Deserialize)]
pub struct CreateProduct {
    pub name: String,
    pub slug: String,
    pub description: String,
    pub images: serde_json::Value,
    pub long_description: Option<String>,
    pub category: String,
    pub other_names: Option<serde_json::Value>,
    pub hidden_names: Option<serde_json::Value>,
    pub properties: Option<serde_json::Value>,
    pub min_price: Option<Decimal>,
    pub purity_label: Option<String>,
    pub assay_constituents: Option<serde_json::Value>,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
}

/// Input for updating a product.
#[derive(Debug, Deserialize)]
pub struct UpdateProduct {
    pub name: Option<String>,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub images: Option<serde_json::Value>,
    pub is_active: Option<bool>,
    pub popularity_rank: Option<i32>,
    pub long_description: Option<String>,
    pub category: Option<String>,
    pub other_names: Option<serde_json::Value>,
    pub hidden_names: Option<serde_json::Value>,
    pub properties: Option<serde_json::Value>,
    pub min_price: Option<Decimal>,
    pub purity_label: Option<String>,
    pub assay_constituents: Option<serde_json::Value>,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
    /// Owning vendor id (marketplace). `None` = leave unchanged.
    pub vendor_id: Option<Uuid>,
}

/// Parameters for advanced product search.
#[derive(Debug, Clone)]
pub struct AdvancedSearchParams<'a> {
    /// Full-text search query.
    pub query: &'a str,
    /// Page number (1-indexed).
    pub page: i64,
    /// Results per page.
    pub limit: i64,
    /// Optional category filter.
    pub category: Option<&'a str>,
    /// Optional sort order: `price_asc`, `price_desc`, `name`, `newest`, or relevance.
    pub sort: Option<&'a str>,
    /// Optional minimum price filter.
    pub min_price: Option<f64>,
    /// Optional maximum price filter.
    pub max_price: Option<f64>,
}

/// Repository for product database operations.
#[derive(Clone)]
pub struct ProductRepo {
    pool: PgPool,
}

impl ProductRepo {
    /// Create a new product repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Slim variant of [`Self::list_active`] used by the public listing endpoint.
    ///
    /// Same query plan as `list_active`, but reads only the columns that the
    /// homepage and catalog grids render (see [`ProductListItem`]).
    /// Batch-attach approved-review aggregates to a product page (join-free).
    pub async fn attach_ratings(&self, rows: &mut [ProductListItem]) -> Result<(), sqlx::Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let agg: Vec<(Uuid, Option<rust_decimal::Decimal>, i64)> = sqlx::query_as(
            r"SELECT product_id, AVG(rating)::numeric AS avg_rating, COUNT(*) AS review_count
                 FROM product_reviews
                WHERE is_approved = true AND product_id = ANY($1)
                GROUP BY product_id",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let mut map = std::collections::HashMap::new();
        for (id, avg, count) in agg {
            map.insert(id, (avg, count));
        }
        for row in rows.iter_mut() {
            if let Some((avg, count)) = map.get(&row.id) {
                row.avg_rating = *avg;
                row.review_count = *count;
            }
        }
        Ok(())
    }

    /// Batch-attach active variant summaries (id/name/price) to a product
    /// page (join-free). One query for the whole page — the cart flow needs
    /// real `variant_id`s, and the GUI never calls the detail endpoints.
    pub async fn attach_variants(&self, rows: &mut [ProductListItem]) -> Result<(), sqlx::Error> {
        /// Row projection: variant columns plus the owning product id.
        #[derive(sqlx::FromRow)]
        struct VariantRow {
            product_id: Uuid,
            id: Uuid,
            name: String,
            price: Decimal,
            is_vegetarian: Option<bool>,
            is_vegan: Option<bool>,
            is_halal: Option<bool>,
            is_gluten_free: Option<bool>,
            allergens: Option<Vec<String>>,
            sold_out: bool,
        }
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let variants: Vec<VariantRow> = sqlx::query_as(
            r"SELECT pv.product_id, pv.id, pv.name, pv.price,
                      pv.is_vegetarian, pv.is_vegan, pv.is_halal, pv.is_gluten_free, pv.allergens,
                      (COALESCE(mo.sold_out, false) OR pv.stock <= 0) AS sold_out
                 FROM product_variants pv
                 LEFT JOIN menu_item_ops mo ON mo.variant_id = pv.id
                WHERE pv.is_active = true AND pv.product_id = ANY($1)
                ORDER BY pv.price ASC",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let mut map: std::collections::HashMap<Uuid, Vec<VariantSummary>> =
            std::collections::HashMap::new();
        for row in variants {
            map.entry(row.product_id).or_default().push(VariantSummary {
                id: row.id,
                name: row.name,
                price: row.price,
                is_vegetarian: row.is_vegetarian,
                is_vegan: row.is_vegan,
                is_halal: row.is_halal,
                is_gluten_free: row.is_gluten_free,
                allergens: row.allergens,
                sold_out: row.sold_out,
            });
        }
        for row in rows.iter_mut() {
            if let Some(list) = map.get(&row.id) {
                row.variants = list.clone();
            }
        }
        Ok(())
    }

    /// Attach active extras to each product (public menu surface).
    pub async fn attach_extras(&self, rows: &mut [ProductListItem]) -> Result<(), sqlx::Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let extras: Vec<(Uuid, Uuid, String, Decimal)> = sqlx::query_as(
            r"SELECT id, product_id, name, price FROM product_extras
              WHERE is_active = true AND product_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let mut map: std::collections::HashMap<Uuid, Vec<ExtraSummary>> =
            std::collections::HashMap::new();
        for (id, product_id, name, price) in extras {
            map.entry(product_id)
                .or_default()
                .push(ExtraSummary { id, name, price });
        }
        for row in rows.iter_mut() {
            if let Some(list) = map.get(&row.id) {
                row.extras = list.clone();
            }
        }
        Ok(())
    }

    /// Extras catalog for a set of products (order validation + pricing).
    /// Only active rows are returned.
    pub async fn fetch_extras_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid, String, Decimal)>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT id, product_id, name, price FROM product_extras
              WHERE is_active = true AND product_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(product_ids)
        .fetch_all(&self.pool)
        .await
    }

    /// Attach active modifier groups (with their options) to each
    /// product (public menu surface). Two batched queries — groups,
    /// then options — stitched in memory.
    pub async fn attach_modifier_groups(
        &self,
        rows: &mut [ProductListItem],
    ) -> Result<(), sqlx::Error> {
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let groups: Vec<ModifierGroupRow> = sqlx::query_as(
            r"SELECT id, product_id, name, required, min_select, max_select
              FROM product_modifier_groups
              WHERE is_active = true AND product_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        if groups.is_empty() {
            return Ok(());
        }
        let group_ids: Vec<Uuid> = groups.iter().map(|g| g.id).collect();
        let options: Vec<ModifierOptionRow> = sqlx::query_as(
            r"SELECT id, group_id, name, price_delta
              FROM product_modifier_options
              WHERE is_active = true AND group_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(&group_ids)
        .fetch_all(&self.pool)
        .await?;
        let mut options_map: std::collections::HashMap<Uuid, Vec<ModifierOptionSummary>> =
            std::collections::HashMap::new();
        for o in options {
            options_map
                .entry(o.group_id)
                .or_default()
                .push(ModifierOptionSummary {
                    id: o.id,
                    name: o.name,
                    price_delta: o.price_delta,
                });
        }
        let mut map: std::collections::HashMap<Uuid, Vec<ModifierGroupSummary>> =
            std::collections::HashMap::new();
        for g in groups {
            map.entry(g.product_id)
                .or_default()
                .push(ModifierGroupSummary {
                    id: g.id,
                    product_id: g.product_id,
                    name: g.name,
                    required: g.required,
                    min_select: g.min_select,
                    max_select: g.max_select,
                    options: options_map.remove(&g.id).unwrap_or_default(),
                });
        }
        for row in rows.iter_mut() {
            if let Some(list) = map.get(&row.id) {
                row.modifier_groups = list.clone();
            }
        }
        Ok(())
    }

    /// Active modifier groups + options for a set of products (order
    /// validation + pricing). Only active rows are returned.
    pub async fn fetch_modifier_groups_for_products(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<ModifierGroupSummary>, sqlx::Error> {
        let groups: Vec<ModifierGroupRow> = sqlx::query_as(
            r"SELECT id, product_id, name, required, min_select, max_select
              FROM product_modifier_groups
              WHERE is_active = true AND product_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(product_ids)
        .fetch_all(&self.pool)
        .await?;
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        let group_ids: Vec<Uuid> = groups.iter().map(|g| g.id).collect();
        let options: Vec<ModifierOptionRow> = sqlx::query_as(
            r"SELECT id, group_id, name, price_delta
              FROM product_modifier_options
              WHERE is_active = true AND group_id = ANY($1)
              ORDER BY sort ASC, name ASC",
        )
        .bind(&group_ids)
        .fetch_all(&self.pool)
        .await?;
        let mut options_map: std::collections::HashMap<Uuid, Vec<ModifierOptionSummary>> =
            std::collections::HashMap::new();
        for o in options {
            options_map
                .entry(o.group_id)
                .or_default()
                .push(ModifierOptionSummary {
                    id: o.id,
                    name: o.name,
                    price_delta: o.price_delta,
                });
        }
        Ok(groups
            .into_iter()
            .map(|g| ModifierGroupSummary {
                options: options_map.remove(&g.id).unwrap_or_default(),
                id: g.id,
                product_id: g.product_id,
                name: g.name,
                required: g.required,
                min_select: g.min_select,
                max_select: g.max_select,
            })
            .collect())
    }

    /// Admin: all extras for one product (active first, then inactive).
    pub async fn list_extras_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Decimal, i32, bool)>, sqlx::Error> {
        sqlx::query_as(
            r"SELECT id, name, price, sort, is_active FROM product_extras
              WHERE product_id = $1 ORDER BY is_active DESC, sort ASC, name ASC",
        )
        .bind(product_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Admin: create an extra.
    pub async fn create_extra(
        &self,
        product_id: Uuid,
        name: &str,
        price: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO product_extras (product_id, name, price, sort)
              VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(product_id)
        .bind(name)
        .bind(price)
        .bind(sort)
        .fetch_one(&self.pool)
        .await
    }

    /// Admin: all modifier groups (with options) for one product —
    /// active first, then inactive, both sorted.
    pub async fn list_modifier_groups_for_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<ModifierGroupSummary>, sqlx::Error> {
        let groups: Vec<ModifierGroupRow> = sqlx::query_as(
            r"SELECT id, product_id, name, required, min_select, max_select
              FROM product_modifier_groups
              WHERE product_id = $1
              ORDER BY is_active DESC, sort ASC, name ASC",
        )
        .bind(product_id)
        .fetch_all(&self.pool)
        .await?;
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        let group_ids: Vec<Uuid> = groups.iter().map(|g| g.id).collect();
        let options: Vec<ModifierOptionRow> = sqlx::query_as(
            r"SELECT id, group_id, name, price_delta
              FROM product_modifier_options
              WHERE group_id = ANY($1)
              ORDER BY is_active DESC, sort ASC, name ASC",
        )
        .bind(&group_ids)
        .fetch_all(&self.pool)
        .await?;
        let mut options_map: std::collections::HashMap<Uuid, Vec<ModifierOptionSummary>> =
            std::collections::HashMap::new();
        for o in options {
            options_map
                .entry(o.group_id)
                .or_default()
                .push(ModifierOptionSummary {
                    id: o.id,
                    name: o.name,
                    price_delta: o.price_delta,
                });
        }
        Ok(groups
            .into_iter()
            .map(|g| ModifierGroupSummary {
                options: options_map.remove(&g.id).unwrap_or_default(),
                id: g.id,
                product_id: g.product_id,
                name: g.name,
                required: g.required,
                min_select: g.min_select,
                max_select: g.max_select,
            })
            .collect())
    }

    /// Admin: create a modifier group.
    pub async fn create_modifier_group(
        &self,
        product_id: Uuid,
        name: &str,
        required: bool,
        min_select: i32,
        max_select: i32,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO product_modifier_groups
                (product_id, name, required, min_select, max_select, sort)
              VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        )
        .bind(product_id)
        .bind(name)
        .bind(required)
        .bind(min_select)
        .bind(max_select)
        .bind(sort)
        .fetch_one(&self.pool)
        .await
    }

    /// Admin: update a modifier group's mutable fields.
    pub async fn update_modifier_group(
        &self,
        group_id: Uuid,
        update: &ModifierGroupUpdate,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE product_modifier_groups
              SET name = $2, required = $3, min_select = $4, max_select = $5,
                  sort = $6, is_active = $7
              WHERE id = $1",
        )
        .bind(group_id)
        .bind(&update.name)
        .bind(update.required)
        .bind(update.min_select)
        .bind(update.max_select)
        .bind(update.sort)
        .bind(update.is_active)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Admin: create a modifier option inside a group.
    pub async fn create_modifier_option(
        &self,
        group_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
    ) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar(
            r"INSERT INTO product_modifier_options (group_id, name, price_delta, sort)
              VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(group_id)
        .bind(name)
        .bind(price_delta)
        .bind(sort)
        .fetch_one(&self.pool)
        .await
    }

    /// Admin: update a modifier option.
    pub async fn update_modifier_option(
        &self,
        option_id: Uuid,
        name: &str,
        price_delta: Decimal,
        sort: i32,
        is_active: bool,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r"UPDATE product_modifier_options
              SET name = $2, price_delta = $3, sort = $4, is_active = $5
              WHERE id = $1",
        )
        .bind(option_id)
        .bind(name)
        .bind(price_delta)
        .bind(sort)
        .bind(is_active)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Admin: deactivate an extra (rows are never deleted — history).
    pub async fn deactivate_extra(&self, extra_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE product_extras SET is_active = false WHERE id = $1 AND is_active = true",
        )
        .bind(extra_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Admin: deactivate a modifier group (rows are never deleted).
    pub async fn deactivate_modifier_group(&self, group_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE product_modifier_groups SET is_active = false WHERE id = $1 AND is_active = true",
        )
        .bind(group_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Admin: deactivate a modifier option (rows are never deleted).
    pub async fn deactivate_modifier_option(&self, option_id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE product_modifier_options SET is_active = false WHERE id = $1 AND is_active = true",
        )
        .bind(option_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_active_summary(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ProductListItem>, i64), sqlx::Error> {
        self.list_active_summary_filtered(page, limit, None).await
    }

    /// Vendor-scoped variant of [`Self::list_active_summary`].
    ///
    /// `Some(vendor)` returns that vendor's catalog **plus** first-party
    /// (vendor-less) products, which are visible everywhere by design.
    /// `None` returns everything (discovery views).
    pub async fn list_active_summary_filtered(
        &self,
        page: i64,
        limit: i64,
        vendor: Option<Uuid>,
    ) -> Result<(Vec<ProductListItem>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ProductListItem>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank,
                     created_at, updated_at,
                     category, min_price,
                     display_image, display_price, compare_at_price, masses, vendor_id
               FROM products WHERE is_active = true
                 AND ($3::uuid IS NULL OR vendor_id IS NULL OR vendor_id = $3)
               ORDER BY popularity_rank ASC NULLS LAST, name ASC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .bind(vendor)
        .fetch_all(&self.pool)
        .await?;
        let mut rows = rows;
        self.attach_ratings(&mut rows).await?;
        self.attach_variants(&mut rows).await?;
        self.attach_extras(&mut rows).await?;
        self.attach_modifier_groups(&mut rows).await?;

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM products WHERE is_active = true
              AND ($1::uuid IS NULL OR vendor_id IS NULL OR vendor_id = $1)",
        )
        .bind(vendor)
        .fetch_one(&self.pool)
        .await?;

        Ok((rows, count.0))
    }

    /// Slim variant of [`Self::search_with_filters`] used by the public
    /// `/api/v1/products/search` endpoint.
    ///
    /// Same query plan as `search_with_filters`, but reads only the columns
    /// the listing UI renders.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_with_filters_summary(
        &self,
        query: Option<&str>,
        category: Option<&str>,
        min_price: Option<f64>,
        max_price: Option<f64>,
        sort_by: Option<&str>,
        page: i64,
        per_page: i64,
        vendor: Option<Uuid>,
    ) -> Result<(Vec<ProductListItem>, i64), sqlx::Error> {
        let offset = (page - 1) * per_page;
        let mut conditions = vec!["is_active = true".to_string()];
        let mut bind_idx = 1;
        let mut has_search = false;
        let mut search_pattern = String::new();

        if let Some(q) = query
            && !q.trim().is_empty()
        {
            search_pattern = q.replace(' ', " & ");
            conditions.push(format!(
                "search_vector @@ to_tsquery('english', ${bind_idx})"
            ));
            has_search = true;
            bind_idx += 1;
        }

        if category.is_some() {
            conditions.push(format!("category = ${bind_idx}"));
            bind_idx += 1;
        }
        if min_price.is_some() {
            conditions.push(format!("min_price >= ${bind_idx}"));
            bind_idx += 1;
        }
        if max_price.is_some() {
            conditions.push(format!("min_price <= ${bind_idx}"));
            bind_idx += 1;
        }

        let vendor_idx = bind_idx;
        bind_idx += 1;
        // None = discovery: no filtering. Some(v) = that vendor's catalog
        // plus first-party (vendor-less) items.
        conditions.push(format!(
            "(${vendor_idx} IS NULL OR vendor_id IS NULL OR vendor_id = ${vendor_idx})"
        ));

        let where_clause = conditions.join(" AND ");

        let order_clause = match sort_by {
            Some("price_asc") => "min_price ASC",
            Some("price_desc") => "min_price DESC",
            Some("newest") => "created_at DESC",
            Some("name") => "name ASC",
            _ if has_search => "ts_rank_cd(search_vector, to_tsquery('english', $1)) DESC",
            _ => "popularity_rank ASC NULLS LAST, name ASC",
        };

        let offset_idx = bind_idx + 1;
        let sql = format!(
            r"SELECT id, name, slug, description, images, is_active,
                      popularity_rank, created_at, updated_at,
                      category, min_price,
                      display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE {where_clause}
               ORDER BY {order_clause}
               LIMIT ${bind_idx} OFFSET ${offset_idx}"
        );

        let mut query_builder = sqlx::query_as::<_, ProductListItem>(&sql);
        if has_search {
            query_builder = query_builder.bind(&search_pattern);
        }
        if let Some(cat) = category {
            query_builder = query_builder.bind(cat);
        }
        if let Some(min) = min_price {
            query_builder = query_builder.bind(min);
        }
        if let Some(max) = max_price {
            query_builder = query_builder.bind(max);
        }
        if let Some(v) = vendor {
            query_builder = query_builder.bind(v);
        } else {
            // Placeholder keeps dollar indices aligned with the condition.
            query_builder = query_builder.bind(None::<Uuid>);
        }
        query_builder = query_builder.bind(per_page);
        query_builder = query_builder.bind(offset);

        let mut rows = query_builder.fetch_all(&self.pool).await?;
        self.attach_ratings(&mut rows).await?;
        self.attach_variants(&mut rows).await?;
        self.attach_extras(&mut rows).await?;
        self.attach_modifier_groups(&mut rows).await?;

        let count_sql = format!(r"SELECT COUNT(*) FROM products WHERE {where_clause}");
        let mut count_query = sqlx::query_as::<_, (i64,)>(&count_sql);
        if has_search {
            count_query = count_query.bind(&search_pattern);
        }
        if let Some(cat) = category {
            count_query = count_query.bind(cat);
        }
        if let Some(min) = min_price {
            count_query = count_query.bind(min);
        }
        if let Some(max) = max_price {
            count_query = count_query.bind(max);
        }
        if let Some(v) = vendor {
            count_query = count_query.bind(v);
        } else {
            count_query = count_query.bind(None::<Uuid>);
        }
        let count = count_query.fetch_one(&self.pool).await?;

        Ok((rows, count.0))
    }

    /// List active products with pagination.
    pub async fn list_active(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                     long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products WHERE is_active = true
               ORDER BY popularity_rank ASC NULLS LAST, name ASC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM products WHERE is_active = true")
            .fetch_one(&self.pool)
            .await?;

        Ok((rows, count.0))
    }

    /// List ALL products (including inactive) for admin view.
    pub async fn list_all(
        &self,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                     long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               ORDER BY is_active DESC, name ASC
               LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM products")
            .fetch_one(&self.pool)
            .await?;

        Ok((rows, count.0))
    }

    /// List ALL products (including inactive) for admin view, with an
    /// optional case-insensitive substring filter.
    ///
    /// When `search` is `Some`, matches against `name`, `slug`, and the
    /// alias arrays (`other_names`, `hidden_names`) — the same alias surface
    /// the storefront autocomplete indexes. A `None` (or empty) filter
    /// returns every product, mirroring [`Self::list_all`].
    pub async fn search_all(
        &self,
        search: Option<&str>,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let rows = sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                     long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE ($1::text IS NULL
                      OR name ILIKE '%' || $1 || '%'
                      OR slug ILIKE '%' || $1 || '%'
                      OR other_names::text ILIKE '%' || $1 || '%'
                      OR hidden_names::text ILIKE '%' || $1 || '%')
               ORDER BY is_active DESC, name ASC
               LIMIT $2 OFFSET $3",
        )
        .bind(search)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM products
             WHERE ($1::text IS NULL
                    OR name ILIKE '%' || $1 || '%'
                    OR slug ILIKE '%' || $1 || '%'
                    OR other_names::text ILIKE '%' || $1 || '%'
                    OR hidden_names::text ILIKE '%' || $1 || '%')",
        )
        .bind(search)
        .fetch_one(&self.pool)
        .await?;

        Ok((rows, count.0))
    }

    /// Find a product by slug, including its active variants.
    pub async fn find_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<ProductWithVariants>, sqlx::Error> {
        let product = sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                     long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products WHERE slug = $1",
        )
        .bind(slug)
        .fetch_optional(&self.pool)
        .await?;

        match product {
            Some(p) => {
                let variants = sqlx::query_as::<_, VariantRow>(
                    r"SELECT id, product_id, name, sku, price, compare_at_price, stock, is_active, created_at, updated_at, mass, image_url, is_vegetarian, is_vegan, is_halal, is_gluten_free, allergens
                       FROM product_variants WHERE product_id = $1 AND is_active = true",
                )
                .bind(p.id)
                .fetch_all(&self.pool)
                .await?;

                Ok(Some(ProductWithVariants {
                    product: p,
                    variants,
                }))
            }
            None => Ok(None),
        }
    }

    /// Search products using full-text search.
    pub async fn search(
        &self,
        query: &str,
        page: i64,
        limit: i64,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let search_pattern = query.replace(' ', " & ");

        let rows = sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                     long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE is_active = true AND search_vector @@ to_tsquery('english', $1)
               ORDER BY ts_rank(search_vector, to_tsquery('english', $1)) DESC
               LIMIT $2 OFFSET $3",
        )
        .bind(&search_pattern)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM products WHERE is_active = true AND search_vector @@ to_tsquery('english', $1)",
        )
        .bind(&search_pattern)
        .fetch_one(&self.pool)
        .await?;

        Ok((rows, count.0))
    }

    /// Advanced search with category, price range, and sort options.
    pub async fn search_advanced(
        &self,
        params: &AdvancedSearchParams<'_>,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (params.page - 1) * params.limit;
        let search_pattern = params.query.replace(' ', " & ");

        // Build dynamic query with optional filters
        let mut conditions = vec![
            "is_active = true".to_string(),
            "search_vector @@ to_tsquery('english', $1)".to_string(),
        ];
        let mut bind_idx = 2; // $1 is search_pattern

        if params.category.is_some() {
            conditions.push(format!("category = ${bind_idx}"));
            bind_idx += 1;
        }
        if params.min_price.is_some() {
            conditions.push(format!("min_price >= ${bind_idx}"));
            bind_idx += 1;
        }
        if params.max_price.is_some() {
            conditions.push(format!("min_price <= ${bind_idx}"));
            bind_idx += 1;
        }

        let where_clause = conditions.join(" AND ");

        let order_clause = match params.sort {
            Some("price_asc") => "min_price ASC",
            Some("price_desc") => "min_price DESC",
            Some("name") => "name ASC",
            Some("newest") => "created_at DESC",
            _ => "ts_rank(search_vector, to_tsquery('english', $1)) DESC",
        };

        let offset_idx = bind_idx + 1;
        let sql = format!(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank,
                      created_at, updated_at, long_description, category, other_names, hidden_names,
                      properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE {where_clause}
               ORDER BY {order_clause}
               LIMIT ${bind_idx} OFFSET ${offset_idx}"
        );

        let mut query_builder = sqlx::query_as::<_, ProductRow>(&sql);
        query_builder = query_builder.bind(&search_pattern);
        if let Some(cat) = params.category {
            query_builder = query_builder.bind(cat);
        }
        if let Some(min) = params.min_price {
            query_builder = query_builder.bind(min);
        }
        if let Some(max) = params.max_price {
            query_builder = query_builder.bind(max);
        }
        query_builder = query_builder.bind(params.limit);
        query_builder = query_builder.bind(offset);

        let rows = query_builder.fetch_all(&self.pool).await?;

        // Count query with same filters
        let count_sql = format!(r"SELECT COUNT(*) FROM products WHERE {where_clause}");
        let mut count_query = sqlx::query_as::<_, (i64,)>(&count_sql);
        count_query = count_query.bind(&search_pattern);
        if let Some(cat) = params.category {
            count_query = count_query.bind(cat);
        }
        if let Some(min) = params.min_price {
            count_query = count_query.bind(min);
        }
        if let Some(max) = params.max_price {
            count_query = count_query.bind(max);
        }
        let count = count_query.fetch_one(&self.pool).await?;

        Ok((rows, count.0))
    }

    /// Create a new product.
    pub async fn create(&self, input: CreateProduct) -> Result<ProductRow, sqlx::Error> {
        sqlx::query_as::<_, ProductRow>(
            r"INSERT INTO products (name, slug, description, images, long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
               RETURNING id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                         long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id",
        )
        .bind(input.name)
        .bind(input.slug)
        .bind(input.description)
        .bind(input.images)
        .bind(input.long_description)
        .bind(input.category)
        .bind(input.other_names.unwrap_or_else(|| serde_json::json!([])))
        .bind(input.hidden_names.unwrap_or_else(|| serde_json::json!([])))
        .bind(input.properties.unwrap_or_else(|| serde_json::json!({})))
        .bind(input.min_price.unwrap_or(Decimal::ZERO))
        .bind(input.purity_label)
        .bind(input.assay_constituents.unwrap_or_else(|| serde_json::json!([])))
        .bind(input.hs_code)
        .bind(input.country_of_origin)
        .fetch_one(&self.pool)
        .await
    }

    /// Update an existing product and preserve its previous slug for redirects.
    pub async fn update(&self, id: Uuid, input: UpdateProduct) -> Result<ProductRow, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let old_slug: String = sqlx::query_scalar("SELECT slug FROM products WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let new_slug = input.slug.clone();

        let product = sqlx::query_as::<_, ProductRow>(
            r"UPDATE products SET
               name = COALESCE($2, name),
               slug = COALESCE($3, slug),
               description = COALESCE($4, description),
               images = COALESCE($5, images),
               is_active = COALESCE($6, is_active),
               popularity_rank = COALESCE($7, popularity_rank),
               long_description = COALESCE($8, long_description),
               category = COALESCE($9, category),
               other_names = COALESCE($10, other_names),
               hidden_names = COALESCE($11, hidden_names),
               properties = COALESCE($12, properties),
               min_price = COALESCE($13, min_price),
               purity_label = COALESCE($14, purity_label),
               assay_constituents = COALESCE($15, assay_constituents),
               hs_code = COALESCE($16, hs_code),
               country_of_origin = COALESCE($17, country_of_origin),
               vendor_id = COALESCE($18, vendor_id),
               embedding = CASE
                   -- The embedded text is name + category + description
                   -- (ecom_core::embedding::product_embedding_text). When any
                   -- of it changes, the stored vector now describes a product
                   -- that no longer exists — drop it so the backfill worker's
                   -- next cycle re-embeds. Unqualified columns are the OLD
                   -- values (SET expressions see the pre-update row), so each
                   -- IS DISTINCT FROM compares old against what will be
                   -- written; a same-text update keeps its vector, and NULL
                   -- handling is IS DISTINCT FROM's job.
                   WHEN name IS DISTINCT FROM COALESCE($2, name)
                     OR category IS DISTINCT FROM COALESCE($9, category)
                     OR description IS DISTINCT FROM COALESCE($4, description)
                   THEN NULL
                   ELSE embedding END,
               updated_at = now()
               WHERE id = $1
               RETURNING id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                         long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id",
        )
        .bind(id)
        .bind(input.name)
        .bind(&new_slug)
        .bind(input.description)
        .bind(input.images)
        .bind(input.is_active)
        .bind(input.popularity_rank)
        .bind(input.long_description)
        .bind(input.category)
        .bind(input.other_names)
        .bind(input.hidden_names)
        .bind(input.properties)
        .bind(input.min_price)
        .bind(input.purity_label)
        .bind(input.assay_constituents)
        .bind(input.hs_code)
        .bind(input.country_of_origin)
        .bind(input.vendor_id)
        .fetch_one(&mut *tx)
        .await?;

        if new_slug.as_deref().is_some_and(|slug| slug != old_slug) {
            sqlx::query(
                "INSERT INTO product_slug_history (slug, product_id) VALUES ($1, $2) ON CONFLICT (slug) DO NOTHING",
            )
            .bind(old_slug)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(product)
    }

    /// Soft-delete a product (set `is_active` = false).
    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result =
            sqlx::query("UPDATE products SET is_active = false, updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;

        Ok(result.rows_affected() > 0)
    }

    /// Full-text search using `ts_rank_cd` for relevance scoring.
    ///
    /// Returns products ranked by how closely they match the query, combining
    /// coverage-density ranking with term frequency for accurate relevance.
    pub async fn search_fulltext(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchResult>, sqlx::Error> {
        let search_pattern = query.replace(' ', " & ");
        let rows = sqlx::query_as::<_, SearchResult>(
            r"SELECT id, name, slug, description, images, is_active,
                      popularity_rank, created_at, updated_at, long_description, category,
                      other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses,
                      ts_rank_cd(search_vector, to_tsquery('english', $1))::float8 AS relevance_score
               FROM products
               WHERE is_active = true
                 AND search_vector @@ to_tsquery('english', $1)
               ORDER BY relevance_score DESC
               LIMIT $2",
        )
        .bind(&search_pattern)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows)
    }

    /// Autocomplete suggestions using trigram similarity across name + category
    /// + JSONB alias arrays.
    ///
    /// Match surface (all four are OR-evaluated, then scored with `GREATEST`):
    ///   * `name`                       — primary display string
    ///   * `category`                   — taxonomy
    ///   * `other_names::text`          — public aliases (JSONB text array flattened to text)
    ///   * `hidden_names::text`         — operator/brand-only aliases (same flatten)
    ///
    /// All four columns have a GIN trigram index in production
    /// (see migration `1700000035_search_vector_other_names_and_hidden_names.sql`),
    /// so the `% $1` predicate stays cheap. The returned `sim` is the maximum
    /// similarity across all four match fields, so when a user types an alias
    /// they get a confident score even though `name` itself didn't match.
    ///
    /// Companion plan: `.specs/09_search_aliases/PLAN.md`.
    pub async fn search_suggest(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<SearchSuggestion>, sqlx::Error> {
        // Defensive jsonb_typeof guard below: a row whose other_names /
        // hidden_names is JSON null (`'null'::jsonb`) — unlikely but legal —
        // would otherwise cast to the literal string 'null' and could match
        // a user typing "null" with sim=1.0. Restricting similarity to JSON
        // arrays keeps the score well-defined. See
        // `crates/db/migrations/1700000035_search_vector_other_names_and_hidden_names.sql`
        // for the matching `search_vector` trigger guard.
        let rows = sqlx::query_as::<_, SearchSuggestion>(
            r"SELECT name, slug, category,
                      GREATEST(
                        similarity(name,                  $1),
                        similarity(category,              $1),
                        CASE WHEN jsonb_typeof(other_names)  = 'array' THEN similarity(other_names::text,  $1) ELSE 0.0 END,
                        CASE WHEN jsonb_typeof(hidden_names) = 'array' THEN similarity(hidden_names::text, $1) ELSE 0.0 END
                      )::float8 AS sim
               FROM products
               WHERE is_active = true
                 AND (
                          name                  % $1
                       OR category              % $1
                       OR (jsonb_typeof(other_names)  = 'array' AND other_names::text  % $1)
                       OR (jsonb_typeof(hidden_names) = 'array' AND hidden_names::text % $1)
                     )
               ORDER BY sim DESC
               LIMIT $2",
        )
        .bind(query)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows)
    }

    /// Search with filters: category, price range, sort, and pagination.
    ///
    /// Uses full-text search when a query is provided, otherwise returns
    /// all active products filtered by the given criteria.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_with_filters(
        &self,
        query: Option<&str>,
        category: Option<&str>,
        min_price: Option<f64>,
        max_price: Option<f64>,
        sort_by: Option<&str>,
        page: i64,
        per_page: i64,
    ) -> Result<(Vec<ProductRow>, i64), sqlx::Error> {
        let offset = (page - 1) * per_page;
        let mut conditions = vec!["is_active = true".to_string()];
        let mut bind_idx = 1;
        let mut has_search = false;
        let mut search_pattern = String::new();

        if let Some(q) = query
            && !q.trim().is_empty()
        {
            search_pattern = q.replace(' ', " & ");
            conditions.push(format!(
                "search_vector @@ to_tsquery('english', ${bind_idx})"
            ));
            has_search = true;
            bind_idx += 1;
        }

        if category.is_some() {
            conditions.push(format!("category = ${bind_idx}"));
            bind_idx += 1;
        }
        if min_price.is_some() {
            conditions.push(format!("min_price >= ${bind_idx}"));
            bind_idx += 1;
        }
        if max_price.is_some() {
            conditions.push(format!("min_price <= ${bind_idx}"));
            bind_idx += 1;
        }

        let where_clause = conditions.join(" AND ");

        let order_clause = match sort_by {
            Some("price_asc") => "min_price ASC",
            Some("price_desc") => "min_price DESC",
            Some("newest") => "created_at DESC",
            Some("name") => "name ASC",
            _ if has_search => "ts_rank_cd(search_vector, to_tsquery('english', $1)) DESC",
            _ => "popularity_rank ASC NULLS LAST, name ASC",
        };

        let offset_idx = bind_idx + 1;
        let sql = format!(
            r"SELECT id, name, slug, description, images, is_active,
                      popularity_rank, created_at, updated_at, long_description, category,
                      other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE {where_clause}
               ORDER BY {order_clause}
               LIMIT ${bind_idx} OFFSET ${offset_idx}"
        );

        let mut query_builder = sqlx::query_as::<_, ProductRow>(&sql);
        if has_search {
            query_builder = query_builder.bind(&search_pattern);
        }
        if let Some(cat) = category {
            query_builder = query_builder.bind(cat);
        }
        if let Some(min) = min_price {
            query_builder = query_builder.bind(min);
        }
        if let Some(max) = max_price {
            query_builder = query_builder.bind(max);
        }
        query_builder = query_builder.bind(per_page);
        query_builder = query_builder.bind(offset);

        let rows = query_builder.fetch_all(&self.pool).await?;

        // Count query with same filters
        let count_sql = format!(r"SELECT COUNT(*) FROM products WHERE {where_clause}");
        let mut count_query = sqlx::query_as::<_, (i64,)>(&count_sql);
        if has_search {
            count_query = count_query.bind(&search_pattern);
        }
        if let Some(cat) = category {
            count_query = count_query.bind(cat);
        }
        if let Some(min) = min_price {
            count_query = count_query.bind(min);
        }
        if let Some(max) = max_price {
            count_query = count_query.bind(max);
        }
        let count = count_query.fetch_one(&self.pool).await?;

        Ok((rows, count.0))
    }

    // ── Variant operations ──────────────────────────────────────────

    /// Find a single product by ID.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<ProductRow>, sqlx::Error> {
        sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                      long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Resolve a historical product slug to the product's current slug.
    pub async fn find_slug_redirect(&self, slug: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT p.slug FROM product_slug_history h JOIN products p ON p.id = h.product_id WHERE h.slug = $1",
        )
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
    }

    /// Return the product that previously owned a slug, if any. Used to
    /// distinguish a slug reserved by a different product from one the
    /// product itself previously used (which it may safely reclaim).
    pub async fn find_slug_owner(&self, slug: &str) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar("SELECT product_id FROM product_slug_history WHERE slug = $1")
            .bind(slug)
            .fetch_optional(&self.pool)
            .await
    }

    /// Check if a product exists by ID.
    pub async fn exists(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let row: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM products WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    /// List all variants for a product (including inactive, for admin view).
    pub async fn list_variants_by_product(
        &self,
        product_id: Uuid,
    ) -> Result<Vec<VariantRow>, sqlx::Error> {
        sqlx::query_as::<_, VariantRow>(
            r"SELECT id, product_id, name, sku, price, compare_at_price, stock, is_active, created_at, updated_at, mass, image_url, is_vegetarian, is_vegan, is_halal, is_gluten_free, allergens
               FROM product_variants WHERE product_id = $1",
        )
        .bind(product_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Batch-fetch variants for multiple product IDs.
    ///
    /// Single round-trip replacement for the 1+N fan-out where the
    /// frontend previously called `GET /admin/products/{id}` once per
    /// product. Returns `VariantRow` directly so callers group by
    /// `product_id` on their side; no intermediate summary struct needed.
    pub async fn list_variants_by_product_ids(
        &self,
        product_ids: &[Uuid],
    ) -> Result<Vec<VariantRow>, sqlx::Error> {
        sqlx::query_as::<_, VariantRow>(
            r"SELECT id, product_id, name, sku, price, compare_at_price, stock, is_active, created_at, updated_at, mass, image_url, is_vegetarian, is_vegan, is_halal, is_gluten_free, allergens
               FROM product_variants
              WHERE product_id = ANY($1)
              ORDER BY product_id, mass NULLS LAST, name",
        )
        .bind(product_ids)
        .fetch_all(&self.pool)
        .await
    }

    /// Create a new product variant.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_variant(
        &self,
        product_id: Uuid,
        name: &str,
        sku: &str,
        price: Decimal,
        stock: i32,
        mass: Option<i16>,
        compare_at_price: Option<Decimal>,
        image_url: Option<&str>,
        is_vegetarian: Option<bool>,
        is_vegan: Option<bool>,
        is_halal: Option<bool>,
        is_gluten_free: Option<bool>,
    ) -> Result<VariantRow, sqlx::Error> {
        let row = sqlx::query_as::<_, VariantRow>(
            r"INSERT INTO product_variants (product_id, name, sku, price, stock, mass, compare_at_price,
                                            image_url, is_vegetarian, is_vegan, is_halal, is_gluten_free)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
               RETURNING id, product_id, name, sku, price, compare_at_price, stock, is_active, created_at, updated_at, mass, image_url,
                         is_vegetarian, is_vegan, is_halal, is_gluten_free, allergens",
        )
        .bind(product_id)
        .bind(name)
        .bind(sku)
        .bind(price)
        .bind(stock)
        .bind(mass)
        .bind(compare_at_price)
        .bind(image_url)
        .bind(is_vegetarian)
        .bind(is_vegan)
        .bind(is_halal)
        .bind(is_gluten_free)
        .fetch_one(&self.pool)
        .await?;

        self.recalculate_display_fields(product_id).await?;
        Ok(row)
    }

    /// Update a product variant.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_variant(
        &self,
        id: Uuid,
        name: Option<&str>,
        sku: Option<&str>,
        price: Option<Decimal>,
        stock: Option<i32>,
        is_active: Option<bool>,
        mass: Option<i16>,
        image_url: Option<&str>,
        compare_at_price: Option<Decimal>,
        is_vegetarian: Option<bool>,
        is_vegan: Option<bool>,
        is_halal: Option<bool>,
        is_gluten_free: Option<bool>,
        allergens: Option<Vec<String>>,
    ) -> Result<VariantRow, sqlx::Error> {
        let row = sqlx::query_as::<_, VariantRow>(
            r"UPDATE product_variants SET
               name = COALESCE($2, name), sku = COALESCE($3, sku),
               price = COALESCE($4, price), stock = COALESCE($5, stock),
               is_active = COALESCE($6, is_active), mass = COALESCE($7, mass),
               image_url = COALESCE($8, image_url),
               compare_at_price = COALESCE($9, compare_at_price),
               is_vegetarian = COALESCE($10, is_vegetarian),
               is_vegan = COALESCE($11, is_vegan),
               is_halal = COALESCE($12, is_halal),
               is_gluten_free = COALESCE($13, is_gluten_free),
               allergens = COALESCE($14, allergens), updated_at = now()
               WHERE id = $1
               RETURNING id, product_id, name, sku, price, compare_at_price, stock, is_active, created_at, updated_at, mass, image_url,
                         is_vegetarian, is_vegan, is_halal, is_gluten_free, allergens",
        )
        .bind(id)
        .bind(name)
        .bind(sku)
        .bind(price)
        .bind(stock)
        .bind(is_active)
        .bind(mass)
        .bind(image_url)
        .bind(compare_at_price)
        .bind(is_vegetarian)
        .bind(is_vegan)
        .bind(is_halal)
        .bind(is_gluten_free)
        .bind(&allergens)
        .fetch_one(&self.pool)
        .await?;

        self.recalculate_display_fields(row.product_id).await?;
        Ok(row)
    }

    /// Hard-delete a variant. Fails with a foreign-key constraint error if
    /// the variant is referenced by batches, orders, subscriptions, or tier pricing.
    pub async fn delete_variant(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        // Look up product_id before deleting so we can recalculate.
        let product_id: Option<(Uuid,)> =
            sqlx::query_as("SELECT product_id FROM product_variants WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;

        let result = sqlx::query("DELETE FROM product_variants WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;

        if let Some((pid,)) = product_id {
            self.recalculate_display_fields(pid).await?;
        }
        Ok(result.rows_affected() > 0)
    }

    /// Toggle a variant's `is_active` flag and recalculate the parent product's display fields.
    pub async fn toggle_variant_active(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let product_id: Option<(Uuid,)> =
            sqlx::query_as("SELECT product_id FROM product_variants WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;

        let result = sqlx::query(
            "UPDATE product_variants SET is_active = NOT is_active, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;

        if let Some((pid,)) = product_id {
            self.recalculate_display_fields(pid).await?;
        }
        Ok(result.rows_affected() > 0)
    }

    /// Recalculate `display_image`, `display_price`, `compare_at_price`, and `masses` for a product from its active variants.
    ///
    /// - `display_image`: `image_url` of the variant with the highest `mass` (that has an image)
    /// - `display_price`: `price` of the variant with the lowest `mass`
    /// - `compare_at_price`: compare-at ("was") price of the variant with the lowest `mass`
    /// - `masses`: comma-separated distinct variant names sorted by mass ascending (e.g. `"5mg,10mg,15mg"`)
    ///
    /// Called automatically after every variant create/update/delete/toggle.
    /// If no active variants with mass exist, all four fields are set to NULL.
    pub async fn recalculate_display_fields(&self, product_id: Uuid) -> Result<(), sqlx::Error> {
        // display_image: image of the highest-mass variant that has an image
        let display_image: Option<String> = sqlx::query_scalar(
            r"SELECT image_url FROM product_variants
               WHERE product_id = $1 AND is_active = true
                 AND image_url IS NOT NULL AND mass IS NOT NULL
               ORDER BY mass DESC LIMIT 1",
        )
        .bind(product_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();

        // display_price: price of the lowest-mass variant
        let display_price: Option<Decimal> = sqlx::query_scalar(
            r"SELECT price FROM product_variants
               WHERE product_id = $1 AND is_active = true AND mass IS NOT NULL
               ORDER BY mass ASC LIMIT 1",
        )
        .bind(product_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();

        // compare_at_price: compare-at ("was") price of the lowest-mass variant
        let compare_at_price: Option<Decimal> = sqlx::query_scalar(
            r"SELECT compare_at_price FROM product_variants
               WHERE product_id = $1 AND is_active = true AND mass IS NOT NULL
               ORDER BY mass ASC LIMIT 1",
        )
        .bind(product_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten();

        // masses: comma-separated distinct variant names sorted by mass ascending
        let masses_row: Option<(String,)> = sqlx::query_as(
            r"SELECT COALESCE(string_agg(name, ',' ORDER BY mass), '')
               FROM (SELECT DISTINCT name, mass
                     FROM product_variants
                     WHERE product_id = $1 AND is_active = true
                       AND name IS NOT NULL AND name <> '' AND mass IS NOT NULL) v",
        )
        .bind(product_id)
        .fetch_optional(&self.pool)
        .await?;
        let masses: Option<String> =
            masses_row.and_then(|(s,)| if s.is_empty() { None } else { Some(s) });

        sqlx::query(
            "UPDATE products SET display_image = $1, display_price = $2, masses = $3, compare_at_price = $4, updated_at = now() WHERE id = $5",
        )
        .bind(&display_image)
        .bind(display_price)
        .bind(&masses)
        .bind(compare_at_price)
        .bind(product_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Get the stock count for a variant.
    pub async fn get_variant_stock(&self, id: Uuid) -> Result<Option<i32>, sqlx::Error> {
        let row: Option<(i32,)> =
            sqlx::query_as("SELECT stock FROM product_variants WHERE id = $1 AND is_active = true")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(s,)| s))
    }

    // ── Batch variant fetch (for cart validation / order creation) ──

    /// Batch-fetch active variants with their parent product names by IDs.
    pub async fn fetch_variants_active_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<VariantForOrder>, sqlx::Error> {
        sqlx::query_as::<_, VariantForOrder>(
            r"SELECT pv.id, pv.name, pv.sku, pv.price, pv.stock, p.name as product_name,
                      p.vendor_id, pv.allergens, pv.product_id
               FROM product_variants pv
               JOIN products p ON p.id = pv.product_id
               WHERE pv.id = ANY($1) AND pv.is_active = true AND p.is_active = true",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
    }

    /// Find a single active variant by its SKU, including the parent product name.
    pub async fn find_variant_by_sku(
        &self,
        sku: &str,
    ) -> Result<Option<VariantForOrder>, sqlx::Error> {
        sqlx::query_as::<_, VariantForOrder>(
            r"SELECT pv.id, pv.name, pv.sku, pv.price, pv.stock, p.name as product_name
               FROM product_variants pv
               JOIN products p ON p.id = pv.product_id
               WHERE pv.sku = $1 AND pv.is_active = true AND p.is_active = true",
        )
        .bind(sku)
        .fetch_optional(&self.pool)
        .await
    }

    /// Batch-fetch variant IDs with their price and active flags.
    pub async fn fetch_variant_prices_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<Vec<VariantPriceCheck>, sqlx::Error> {
        sqlx::query_as::<_, VariantPriceCheck>(
            r"SELECT pv.id, pv.price, pv.is_active, p.is_active as product_active
               FROM product_variants pv
               JOIN products p ON p.id = pv.product_id
               WHERE pv.id = ANY($1)",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
    }

    // ── Image operations ────────────────────────────────────────────

    /// Get the images JSON array for a product.
    pub async fn get_images(&self, id: Uuid) -> Result<Option<serde_json::Value>, sqlx::Error> {
        sqlx::query_scalar("SELECT images FROM products WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }

    /// Update the images JSON array for a product.
    pub async fn update_images(
        &self,
        id: Uuid,
        images: &serde_json::Value,
    ) -> Result<bool, sqlx::Error> {
        let result =
            sqlx::query("UPDATE products SET images = $2, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(images)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    // ── Ranking operations ──────────────────────────────────────────

    /// Update popularity rankings for multiple products.
    pub async fn update_rankings(&self, updates: &[RankingUpdate]) -> Result<(), sqlx::Error> {
        for item in updates {
            sqlx::query(
                "UPDATE products SET popularity_rank = $2, updated_at = now() WHERE id = $1",
            )
            .bind(item.id)
            .bind(item.popularity_rank)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Set product rankings from an ordered list of product IDs.
    ///
    /// Products in the list get ranks 1..N (1 = best).
    /// Products NOT in the list get `popularity_rank = NULL`.
    /// All products are updated in a single transaction.
    pub async fn set_rankings(&self, ranked_ids: &[Uuid]) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;

        // First, clear ALL rankings (set to NULL)
        sqlx::query("UPDATE products SET popularity_rank = NULL")
            .execute(&mut *tx)
            .await?;

        // Then, assign ranks 1..N for the provided IDs
        for (i, id) in ranked_ids.iter().enumerate() {
            let rank = i32::try_from(i + 1).unwrap_or(i32::MAX);
            sqlx::query("UPDATE products SET popularity_rank = $2 WHERE id = $1")
                .bind(id)
                .bind(rank)
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// List ALL products for the rankings page (both ranked and unranked).
    ///
    /// Returns `(id, name, slug, is_active, popularity_rank, display_image, display_price)`.
    pub async fn list_for_rankings(&self) -> Result<Vec<RankingProductRow>, sqlx::Error> {
        sqlx::query_as::<_, RankingProductRow>(
            r"SELECT id, name, slug, is_active, popularity_rank, display_image, display_price
               FROM products
               ORDER BY popularity_rank ASC NULLS LAST, name ASC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// List popular products (those with `popularity_rank > 0`).
    pub async fn list_popular(&self, limit: i64) -> Result<Vec<ProductRow>, sqlx::Error> {
        sqlx::query_as::<_, ProductRow>(
            r"SELECT id, name, slug, description, images, is_active, popularity_rank, created_at, updated_at,
                      long_description, category, other_names, hidden_names, properties, min_price, purity_label, assay_constituents, hs_code, country_of_origin, display_image, display_price, compare_at_price, masses, vendor_id
               FROM products
               WHERE is_active = true AND popularity_rank > 0
               ORDER BY popularity_rank ASC NULLS LAST
               LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    // ── Dynamic pricing support ─────────────────────────────────────

    /// List every active variant that currently has stock, together with the
    /// lowest `cost_price` among its active batches (or `None` when no active
    /// batch exists).
    ///
    /// Used by the dynamic-pricing worker to decide scarcity/clearance
    /// adjustments. Variants with `stock <= 0` are excluded — they cannot be
    /// sold and should not be repriced.
    pub async fn list_active_variants_with_stock(
        &self,
    ) -> Result<Vec<(VariantRow, Option<Decimal>)>, sqlx::Error> {
        let rows = sqlx::query_as::<_, VariantWithCostRow>(
            r"SELECT pv.id, pv.product_id, pv.name, pv.sku, pv.price, pv.compare_at_price, pv.stock,
                      pv.is_active, pv.created_at, pv.updated_at, pv.mass, pv.image_url,
                      (SELECT MIN(b.cost_price)
                         FROM batches b
                        WHERE b.product_variant_id = pv.id AND b.status = 'active')
                        AS lowest_cost_price
                 FROM product_variants pv
                WHERE pv.is_active = true AND pv.stock > 0",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let variant = VariantRow {
                    id: r.id,
                    product_id: r.product_id,
                    name: r.name,
                    sku: r.sku,
                    price: r.price,
                    compare_at_price: r.compare_at_price,
                    stock: r.stock,
                    is_active: r.is_active,
                    created_at: r.created_at,
                    updated_at: r.updated_at,
                    mass: r.mass,
                    image_url: r.image_url,
                    is_vegetarian: None,
                    is_vegan: None,
                    is_halal: None,
                    is_gluten_free: None,
                    allergens: None,
                };
                (variant, r.lowest_cost_price)
            })
            .collect())
    }

    /// Update just the `price` column of a variant, then recalculate the
    /// parent product's display fields.
    ///
    /// This is the single write-path used by the dynamic-pricing worker. It
    /// intentionally does not touch any other column.
    pub async fn update_variant_price(
        &self,
        id: Uuid,
        new_price: Decimal,
    ) -> Result<(), sqlx::Error> {
        // Look up the parent product before writing so we can refresh
        // `display_price` afterwards (mirrors `delete_variant`).
        let product_id: Option<(Uuid,)> =
            sqlx::query_as("SELECT product_id FROM product_variants WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;

        let Some((pid,)) = product_id else {
            // Variant no longer exists — nothing to do.
            return Ok(());
        };

        sqlx::query("UPDATE product_variants SET price = $2, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(new_price)
            .execute(&self.pool)
            .await?;

        self.recalculate_display_fields(pid).await?;
        Ok(())
    }

    // ── Stock alert operations ──────────────────────────────────────

    /// List variants below a stock threshold, with product names.
    pub async fn list_low_stock(&self, threshold: i32) -> Result<Vec<LowStockItem>, sqlx::Error> {
        sqlx::query_as::<_, LowStockItem>(
            r"SELECT pv.id as variant_id, pv.name, pv.stock, p.name as product_name
               FROM product_variants pv
               JOIN products p ON p.id = pv.product_id
               WHERE pv.is_active = true AND pv.stock < $1
               ORDER BY pv.stock ASC",
        )
        .bind(threshold)
        .fetch_all(&self.pool)
        .await
    }

    // ── Full product detail (3-table JOIN) ──────────────────────────

    /// Fetch a product with its variants and active batches via a single JOIN.
    pub async fn find_full_by_slug(&self, slug: &str) -> Result<Vec<VariantBatchRow>, sqlx::Error> {
        sqlx::query_as::<_, VariantBatchRow>(
            r"SELECT
                p.id as product_id, p.name as product_name, p.slug, p.description,
                p.images, p.is_active as product_is_active,
                p.popularity_rank, p.created_at as product_created_at,
                p.updated_at as product_updated_at, p.long_description, p.category,
                p.other_names, p.hidden_names, p.properties, p.min_price, p.purity_label,
                p.assay_constituents, p.hs_code, p.country_of_origin,
                p.display_image, p.display_price, p.compare_at_price,
                pv.id as variant_id, pv.product_id as product_id_fk, pv.name as variant_name,
                pv.sku, pv.price, pv.compare_at_price, pv.stock, pv.is_active as variant_is_active,
                pv.created_at as variant_created_at, pv.updated_at as variant_updated_at,
                pv.mass, pv.image_url,
                b.id as batch_id, b.batch_number, b.quantity, b.remaining_quantity,
                b.cost_price, b.manufacturing_date, b.expiry_date,
                b.status::text as batch_status, b.lot_number,
                b.purity, b.purity_coa_url, b.heavy_metals_coa_url, b.endotoxin_coa_url,
                b.constituent_label,
                b.constituents
               FROM products p
               LEFT JOIN product_variants pv
                 ON pv.product_id = p.id
                 AND pv.is_active = true
               LEFT JOIN batches b
                 ON b.product_variant_id = pv.id
                 AND b.status = 'active'
               WHERE p.slug = $1
               ORDER BY pv.name, b.created_at DESC",
        )
        .bind(slug)
        .fetch_all(&self.pool)
        .await
    }

    // ── Regulatory compliance (CAS numbers + regulatory flags) ──────

    /// List all products that have a CAS number set.
    ///
    /// Returns `(id, name, cas_number)` tuples for the regulatory scanner.
    pub async fn list_products_with_cas(
        &self,
    ) -> Result<Vec<(Uuid, String, Option<String>)>, sqlx::Error> {
        sqlx::query_as::<_, (Uuid, String, Option<String>)>(
            r"SELECT id, name, cas_number FROM products
               WHERE cas_number IS NOT NULL AND cas_number <> ''",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Upsert a regulatory flag for a product + CAS number + region.
    ///
    /// On conflict, updates the regulation type, detail, status, and scan time.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_regulatory_flag(
        &self,
        product_id: Uuid,
        cas_number: &str,
        regulation_type: &str,
        regulation_detail: Option<&str>,
        region: &str,
        status: &str,
    ) -> Result<RegulatoryFlagRow, sqlx::Error> {
        sqlx::query_as::<_, RegulatoryFlagRow>(
            r"INSERT INTO regulatory_flags
                  (product_id, cas_number, regulation_type, regulation_detail, region, status)
               VALUES ($1, $2, $3, $4, $5, $6)
               ON CONFLICT (product_id, cas_number, region) DO UPDATE
               SET regulation_type   = EXCLUDED.regulation_type,
                   regulation_detail = EXCLUDED.regulation_detail,
                   status            = EXCLUDED.status,
                   scanned_at        = NOW()
               RETURNING id, product_id, cas_number, regulation_type, regulation_detail,
                         region, status, scanned_at",
        )
        .bind(product_id)
        .bind(cas_number)
        .bind(regulation_type)
        .bind(regulation_detail)
        .bind(region)
        .bind(status)
        .fetch_one(&self.pool)
        .await
    }

    // ── Product recommendations engine ─────────────────────────────

    /// Get products that are frequently co-purchased with the given variant.
    ///
    /// Uses the `mv_product_co_purchases` materialized view, matching the
    /// supplied variant against either side of the `(variant_a, variant_b)`
    /// pair. Returns distinct product summaries ordered by co-purchase
    /// frequency.
    pub async fn get_related_variants(
        &self,
        variant_id: Uuid,
        limit: i64,
    ) -> Result<Vec<ProductSummary>, sqlx::Error> {
        sqlx::query_as::<_, ProductSummary>(
            r"WITH related AS (
                   SELECT CASE WHEN variant_a = $1 THEN variant_b ELSE variant_a END AS rel_variant,
                          co_purchase_count
                     FROM mv_product_co_purchases
                    WHERE variant_a = $1 OR variant_b = $1
                    ORDER BY co_purchase_count DESC
                    LIMIT $2
               )
               SELECT DISTINCT ON (p.id)
                      p.id, p.name, p.slug, p.category, p.is_active,
                      p.popularity_rank, p.min_price,
                      p.display_image, p.display_price
                 FROM related r
                 JOIN product_variants pv ON pv.id = r.rel_variant
                 JOIN products p ON p.id = pv.product_id
                WHERE p.is_active = true
                ORDER BY p.id, r.co_purchase_count DESC",
        )
        .bind(variant_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Get popular active products within a category.
    ///
    /// Falls back to `popularity_rank` ordering when no co-purchase data
    /// is available, so a freshly-seeded category still returns results.
    pub async fn get_popular_by_category(
        &self,
        category: &str,
        limit: i64,
    ) -> Result<Vec<ProductSummary>, sqlx::Error> {
        sqlx::query_as::<_, ProductSummary>(
            r"SELECT p.id, p.name, p.slug, p.category, p.is_active,
                     p.popularity_rank, p.min_price,
                     p.display_image, p.display_price
                FROM products p
               WHERE p.is_active = true AND p.category = $1
               ORDER BY p.popularity_rank ASC NULLS LAST, p.created_at DESC
               LIMIT $2",
        )
        .bind(category)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
    }

    /// Refresh the `mv_product_co_purchases` materialized view concurrently.
    ///
    /// Requires the unique index `idx_mv_co_purchases_ab` (created by the
    /// schema patch in [`crate::apply_schema_patches`]). Safe to run while
    /// reads are in progress.
    pub async fn refresh_co_purchase_view(&self) -> Result<(), sqlx::Error> {
        sqlx::query("REFRESH MATERIALIZED VIEW CONCURRENTLY mv_product_co_purchases")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn clear_variant_image(&self, id: Uuid) -> Result<Option<VariantRow>, sqlx::Error> {
        let current: Option<Option<String>> =
            sqlx::query_as("SELECT image_url FROM product_variants WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .map(|row: (Option<String>,)| row.0);

        if let Some(Some(url)) = &current {
            tracing::info!("Removing variant image (potential R2 orphan): {}", url);
        }

        let variant = sqlx::query_as::<_, VariantRow>(
            "UPDATE product_variants              SET image_url = NULL, updated_at = NOW()              WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(v) = &variant {
            sqlx::query(
                "UPDATE products SET                  display_image = (                      SELECT image_url FROM product_variants                      WHERE product_id = $1 AND image_url IS NOT NULL                      ORDER BY mass DESC NULLS LAST, created_at ASC                      LIMIT 1                  ),                  updated_at = NOW()                  WHERE id = $1",
            )
            .bind(v.product_id)
            .execute(&self.pool)
            .await?;
        }

        Ok(variant)
    }
}

// ═══════════════════════════════════════════════════════════════
// ADDITIONAL TYPES
// ═══════════════════════════════════════════════════════════════

/// Lightweight product summary used for recommendations and related-product
/// listings. Omits the heavy `description`/`images`/`properties` JSON columns.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct ProductSummary {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub category: String,
    pub is_active: bool,
    pub popularity_rank: Option<i32>,
    pub min_price: Decimal,
    pub display_image: Option<String>,
    pub display_price: Option<Decimal>,
}

/// A variant with parent product name, for cart/order validation.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct VariantForOrder {
    pub id: Uuid,
    pub name: String,
    pub sku: String,
    pub price: Decimal,
    pub stock: i32,
    pub product_name: String,
    /// Owning product (extras validation keys off this).
    #[sqlx(default)]
    pub product_id: Option<Uuid>,
    /// Owning vendor (NULL = first-party / operator-owned).
    #[sqlx(default)]
    pub vendor_id: Option<Uuid>,
    /// UK-regulated allergen disclosure for the confirmation email.
    #[sqlx(default)]
    pub allergens: Option<Vec<String>>,
}

/// A variant's price and active flags, for price validation.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VariantPriceCheck {
    pub id: Uuid,
    pub price: Decimal,
    pub is_active: bool,
    pub product_active: bool,
}

/// A low-stock alert item.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct LowStockItem {
    pub variant_id: Uuid,
    pub name: String,
    pub stock: i32,
    pub product_name: String,
}

/// Input for a ranking update.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RankingUpdate {
    pub id: Uuid,
    pub popularity_rank: i32,
}

/// Lightweight row for the rankings page.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RankingProductRow {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub is_active: bool,
    pub popularity_rank: Option<i32>,
    pub display_image: Option<String>,
    pub display_price: Option<Decimal>,
}

/// Database row for the `regulatory_flags` table.
///
/// Tracks per-product regulatory status (SVHC, ANNEX XVII, etc.)
/// produced by the regulatory scanner worker.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct RegulatoryFlagRow {
    pub id: Uuid,
    pub product_id: Uuid,
    pub cas_number: String,
    pub regulation_type: String,
    pub regulation_detail: Option<String>,
    pub region: String,
    pub status: String,
    pub scanned_at: DateTime<Utc>,
}

/// Internal helper: a [`VariantRow`] plus the lowest active-batch
/// `cost_price`. Only used to decode the dynamic-pricing query; the public
/// API splits it into `(VariantRow, Option<Decimal>)`.
#[derive(Debug, Clone, sqlx::FromRow)]
struct VariantWithCostRow {
    id: Uuid,
    product_id: Uuid,
    name: String,
    sku: String,
    price: Decimal,
    compare_at_price: Option<Decimal>,
    stock: i32,
    is_active: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    mass: Option<i16>,
    image_url: Option<String>,
    lowest_cost_price: Option<Decimal>,
}

/// Flat row from the product + variants + batches JOIN.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VariantBatchRow {
    pub product_id: Uuid,
    pub product_name: String,
    pub slug: String,
    pub description: String,
    pub images: serde_json::Value,
    pub product_is_active: bool,
    pub popularity_rank: Option<i32>,
    pub product_created_at: DateTime<Utc>,
    pub product_updated_at: DateTime<Utc>,
    pub long_description: Option<String>,
    pub category: String,
    pub other_names: serde_json::Value,
    pub hidden_names: serde_json::Value,
    pub properties: serde_json::Value,
    pub min_price: Decimal,
    pub purity_label: Option<String>,
    pub assay_constituents: serde_json::Value,
    pub hs_code: Option<String>,
    pub country_of_origin: Option<String>,
    pub display_image: Option<String>,
    pub display_price: Option<Decimal>,
    pub compare_at_price: Option<Decimal>,
    pub variant_id: Option<Uuid>,
    pub variant_name: Option<String>,
    pub sku: Option<String>,
    pub price: Option<Decimal>,
    pub stock: Option<i32>,
    pub variant_is_active: Option<bool>,
    pub variant_created_at: Option<DateTime<Utc>>,
    pub variant_updated_at: Option<DateTime<Utc>>,
    pub mass: Option<i16>,
    pub image_url: Option<String>,
    pub batch_id: Option<Uuid>,
    pub batch_number: Option<String>,
    pub quantity: Option<i32>,
    pub remaining_quantity: Option<i32>,
    pub cost_price: Option<Decimal>,
    pub manufacturing_date: Option<chrono::NaiveDate>,
    pub expiry_date: Option<chrono::NaiveDate>,
    pub batch_status: Option<String>,
    pub lot_number: Option<String>,
    pub purity: Option<Decimal>,
    pub purity_coa_url: Option<String>,
    pub heavy_metals_coa_url: Option<String>,
    pub endotoxin_coa_url: Option<String>,
    pub constituent_label: Option<String>,
    /// Per-constituent purity/content measurements (JSONB array).
    pub constituents: Option<serde_json::Value>,
}

use ecom_core::ids::{ProductId, VariantId};

impl ProductRow {
    /// Type-safe product ID accessor.
    #[must_use]
    pub const fn typed_id(&self) -> ProductId {
        ProductId::from_uuid(self.id)
    }
}

impl VariantRow {
    /// Type-safe variant ID accessor.
    #[must_use]
    pub const fn typed_id(&self) -> VariantId {
        VariantId::from_uuid(self.id)
    }
}
