//! Bridges the engine's `CatalogPort` onto the agent-facing
//! [`ecom_mcp::AgentCatalogPort`].
//!
//! This is the only place the two worlds meet, and it is deliberately thin:
//! it maps rows to [`AgentProduct`] and translates `sqlx::Error` into the
//! narrow [`AgentError`] vocabulary. It holds no policy of its own — if a
//! decision needs making here, it belongs in `ecom-mcp::tools` where it can
//! be tested without a database.
//!
//! Keeping this in `ecom-http` (rather than in `ecom-db` or the crate itself)
//! preserves the hexagonal rule: `ecom-mcp` knows nothing about Postgres, and
//! `ecom-db` knows nothing about agents.

use async_trait::async_trait;
use ecom_db::repositories::product_repo::{ProductListItem, ProductWithVariants, VariantRow};
use ecom_mcp::{AgentCatalogPort, AgentError, AgentProduct, AgentVariant};
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::ports::CatalogPort;

/// Adapter exposing a [`CatalogPort`] to MCP tool handlers.
pub struct AgentCatalogAdapter {
    catalog: std::sync::Arc<dyn CatalogPort>,
}

impl AgentCatalogAdapter {
    /// Wrap an existing catalog port.
    pub fn new(catalog: std::sync::Arc<dyn CatalogPort>) -> Self {
        Self { catalog }
    }

    /// Fetch variants for a set of products in one round trip.
    ///
    /// A search returns N products; issuing N queries would turn one agent
    /// tool call into a burst of database traffic. Returns an empty map when
    /// the catalog has no variants to offer, which is not an error.
    async fn variants_for(
        &self,
        product_ids: &[Uuid],
    ) -> Result<std::collections::HashMap<Uuid, Vec<AgentVariant>>, AgentError> {
        if product_ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let rows = self
            .catalog
            .list_variants_by_product_ids(product_ids)
            .await
            .map_err(|e| AgentError::Unavailable(e.to_string()))?;
        let mut map: std::collections::HashMap<Uuid, Vec<AgentVariant>> =
            std::collections::HashMap::new();
        for row in rows {
            // Only active, in-stock variants are buyable; offering an agent a
            // variant that cannot be ordered wastes a shopper's turn.
            if !row.is_active || row.stock <= 0 {
                continue;
            }
            map.entry(row.product_id).or_default().push(AgentVariant {
                name: row.name,
                price: decimal_to_string(row.price),
            });
        }
        Ok(map)
    }
}

impl std::fmt::Debug for AgentCatalogAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentCatalogAdapter")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl AgentCatalogPort for AgentCatalogAdapter {
    async fn search(&self, query: &str, limit: i64) -> Result<Vec<AgentProduct>, AgentError> {
        let (rows, _total) = self
            .catalog
            .search_with_filters_summary(Some(query), None, None, None, None, 1, limit, None)
            .await
            .map_err(|e| AgentError::Unavailable(e.to_string()))?;

        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        let variants = self.variants_for(&ids).await?;

        Ok(rows
            .into_iter()
            .map(|row| {
                let id = row.id;
                map_list_item(row, variants.get(&id))
            })
            .collect())
    }

    async fn get_by_slug(&self, slug: &str) -> Result<Option<AgentProduct>, AgentError> {
        let Some(found) = self
            .catalog
            .find_by_slug(slug)
            .await
            .map_err(|e| AgentError::Unavailable(e.to_string()))?
        else {
            return Ok(None);
        };

        // An inactive product must be indistinguishable from a missing one:
        // an agent that can enumerate the unpublished catalog gains a
        // competitive detail for free.
        if !found.product.is_active {
            return Ok(None);
        }

        let ids = [found.product.id];
        let variants = self.variants_for(&ids).await?;
        Ok(Some(map_with_variants(found, variants.get(&ids[0]))))
    }

    async fn suggest(&self, query: &str, limit: i64) -> Result<Vec<String>, AgentError> {
        let rows = self
            .catalog
            .search_suggest(query, limit)
            .await
            .map_err(|e| AgentError::Unavailable(e.to_string()))?;
        // Product names read better to an agent than slugs, and are what a
        // shopper would say next. Deduplicate: trigram suggestions repeat.
        let mut seen = std::collections::HashSet::new();
        Ok(rows
            .into_iter()
            .map(|s| s.name)
            .filter(|name| seen.insert(name.clone()))
            .collect())
    }
}

/// Map a list row, tolerating a missing variant batch.
fn map_list_item(row: ProductListItem, variants: Option<&Vec<AgentVariant>>) -> AgentProduct {
    AgentProduct {
        slug: row.slug,
        name: row.name,
        category: Some(row.category).filter(|c| !c.is_empty()),
        // `min_price` is non-null on the row, so `display_price` is only a
        // refinement of it — never a reason to report no price at all.
        price_from: Some(decimal_to_string(
            row.display_price.unwrap_or(row.min_price),
        )),
        compare_at_price: row.compare_at_price.map(decimal_to_string),
        image_url: row.display_image,
        rating: row.avg_rating.map(decimal_to_string),
        review_count: row.review_count,
        variants: variants.cloned().unwrap_or_default(),
    }
}

/// Map a full product-with-variants row.
fn map_with_variants(
    found: ProductWithVariants,
    variants: Option<&Vec<AgentVariant>>,
) -> AgentProduct {
    let fallback = buyable_variants(&found.variants);
    AgentProduct {
        slug: found.product.slug,
        name: found.product.name,
        category: Some(found.product.category).filter(|c| !c.is_empty()),
        price_from: found
            .product
            .display_price
            .or(Some(found.product.min_price))
            .map(decimal_to_string),
        compare_at_price: found.product.compare_at_price.map(decimal_to_string),
        image_url: found.product.display_image,
        // Ratings are not part of the detail projection; omitting beats
        // reporting a fabricated zero.
        rating: None,
        review_count: 0,
        variants: variants.cloned().unwrap_or(fallback),
    }
}

/// Fallback mapping when the batched variant query returned nothing.
fn buyable_variants(rows: &[VariantRow]) -> Vec<AgentVariant> {
    rows.iter()
        .filter(|r| r.is_active && r.stock > 0)
        .map(|r| AgentVariant {
            name: r.name.clone(),
            price: decimal_to_string(r.price),
        })
        .collect()
}

/// Render a `Decimal` for an agent.
///
/// Money is never a float anywhere in this engine, and it must not become one
/// on the way to a model: `0.1 + 0.2` has to stay exact. `Decimal`'s `Display`
/// preserves scale and precision, so the string round-trips.
fn decimal_to_string(value: Decimal) -> String {
    value.normalize().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ecom_db::repositories::product_repo::ProductRow;
    use serde_json::json;

    fn product_row() -> ProductRow {
        ProductRow {
            id: Uuid::new_v4(),
            name: "Whey Isolate 1kg".into(),
            slug: "whey-isolate-1kg".into(),
            description: "Fast-absorbing isolate.".into(),
            images: json!([]),
            is_active: true,
            popularity_rank: Some(1),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            long_description: None,
            category: "Protein".into(),
            other_names: json!([]),
            hidden_names: json!([]),
            properties: json!({}),
            min_price: Decimal::new(3499, 2),
            purity_label: None,
            assay_constituents: json!([]),
            hs_code: None,
            country_of_origin: None,
            display_image: Some("https://cdn.example/whey.jpg".into()),
            display_price: Some(Decimal::new(3499, 2)),
            compare_at_price: Some(Decimal::new(4200, 2)),
            masses: Some("1000g".into()),
            vendor_id: None,
        }
    }

    /// A variant row with every non-price field defaulted; the tests only
    /// vary price, stock and activity.
    fn variant_row(name: &str, price_cents: i64, stock: i32, is_active: bool) -> VariantRow {
        VariantRow {
            id: Uuid::new_v4(),
            product_id: Uuid::new_v4(),
            name: name.to_string(),
            sku: format!("SKU-{name}"),
            price: Decimal::new(price_cents, 2),
            compare_at_price: None,
            stock,
            is_active,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            mass: None,
            image_url: None,
            is_vegetarian: None,
            is_vegan: None,
            is_halal: None,
            is_gluten_free: None,
            allergens: None,
        }
    }

    #[test]
    fn decimal_rendering_is_exact() {
        // The money rule, applied at the boundary an agent reads.
        assert_eq!(decimal_to_string(Decimal::new(3499, 2)), "34.99");
        assert_eq!(
            decimal_to_string(Decimal::new(1, 2) + Decimal::new(2, 2)),
            "0.03",
            "0.01 + 0.02 must not become 0.030000000000000002"
        );
        // Beyond i64 magnitude, where a float would lose every digit: 28
        // significant figures still round-trip exactly through a string.
        let big = "12345678901234567890123456.78"
            .parse::<Decimal>()
            .expect("28 significant figures is within Decimal's range");
        assert_eq!(decimal_to_string(big), "12345678901234567890123456.78");
    }

    #[test]
    fn decimal_rendering_normalizes_away_scale_noise() {
        // A trailing-zero scale is not information an agent needs.
        assert_eq!(decimal_to_string(Decimal::new(100, 2)), "1");
        assert_eq!(decimal_to_string(Decimal::new(0, 2)), "0");
    }

    #[test]
    fn a_list_row_maps_to_the_agent_shape() {
        let row = ProductListItem {
            id: Uuid::new_v4(),
            name: "Whey Isolate 1kg".into(),
            slug: "whey-isolate-1kg".into(),
            description: "Fast-absorbing isolate.".into(),
            images: json!([]),
            is_active: true,
            popularity_rank: Some(1),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            category: "Protein".into(),
            min_price: Decimal::new(3499, 2),
            display_image: Some("https://cdn.example/whey.jpg".into()),
            display_price: Some(Decimal::new(3499, 2)),
            compare_at_price: Some(Decimal::new(4200, 2)),
            masses: Some("1000g".into()),
            vendor_id: None,
            avg_rating: Some(Decimal::new(46, 1)),
            review_count: 128,
            variants: Vec::new(),
            extras: Vec::new(),
            modifier_groups: Vec::new(),
        };
        let variants = vec![AgentVariant {
            name: "1kg".into(),
            price: "34.99".into(),
        }];

        let product = map_list_item(row, Some(&variants));
        assert_eq!(product.slug, "whey-isolate-1kg");
        assert_eq!(product.price_from.as_deref(), Some("34.99"));
        assert_eq!(product.compare_at_price.as_deref(), Some("42"));
        assert_eq!(product.rating.as_deref(), Some("4.6"));
        assert_eq!(product.review_count, 128);
        assert_eq!(product.variants.len(), 1);
    }

    #[test]
    fn an_empty_category_is_omitted_rather_than_sent_as_blank() {
        let mut row = ProductListItem {
            id: Uuid::new_v4(),
            name: "Mystery Box".into(),
            slug: "mystery-box".into(),
            description: String::new(),
            images: json!([]),
            is_active: true,
            popularity_rank: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            category: String::new(),
            min_price: Decimal::ZERO,
            display_image: None,
            display_price: None,
            compare_at_price: None,
            masses: None,
            vendor_id: None,
            avg_rating: None,
            review_count: 0,
            variants: Vec::new(),
            extras: Vec::new(),
            modifier_groups: Vec::new(),
        };
        let product = map_list_item(row, None);
        assert_eq!(product.category, None);
    }

    #[test]
    fn only_buyable_variants_are_offered() {
        let rows = vec![
            variant_row("In stock", 1000, 5, true),
            variant_row("Sold out", 1200, 0, true),
            variant_row("Discontinued", 1300, 10, false),
        ];
        let buyable = buyable_variants(&rows);
        assert_eq!(buyable.len(), 1, "only in-stock active variants");
        assert_eq!(buyable[0].name, "In stock");
    }

    #[test]
    fn a_detail_row_never_invents_a_rating() {
        let found = ProductWithVariants {
            product: product_row(),
            variants: Vec::new(),
        };
        let product = map_with_variants(found, None);
        // Reporting 0 stars for an unreviewed product would read as "terrible".
        assert_eq!(product.rating, None);
        assert_eq!(product.review_count, 0);
        assert_eq!(product.price_from.as_deref(), Some("34.99"));
    }
}
