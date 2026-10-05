//! The agent-facing catalog seam.
//!
//! This is deliberately *not* `ecom_http::ports::CatalogPort`. That trait
//! carries `sqlx::Error` and thirty methods; an MCP server needs neither.
//! A narrow, engine-agnostic seam means:
//!
//! - brand repos can implement it against any backend (the engine's own
//!   Postgres adapter is one implementation, not a requirement),
//! - tool tests need no database at all,
//! - no infrastructure types leak into model-visible output.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AgentError;

/// A product as an agent sees it: enough to decide and to build a cart,
/// never enough to mutate anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProduct {
    /// Stable public identifier (the product slug — stable across
    /// re-imports, unlike a UUID, which agents tend to echo back wrongly).
    pub slug: String,
    /// Human-readable name.
    pub name: String,
    /// Category label, if the product has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Lowest active variant price, as a decimal string to preserve
    /// precision (`Decimal` never becomes a float on an agent's behalf).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_from: Option<String>,
    /// Strike-through comparison price when the product is discounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_at_price: Option<String>,
    /// Primary image URL for rendering in an agent UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// Mean approved-review rating, when reviews exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    /// Number of approved reviews backing `rating`.
    #[serde(default)]
    pub review_count: i64,
    /// Buyable variants — `(name, price)` pairs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<AgentVariant>,
}

/// One buyable variant of a product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentVariant {
    /// Variant name (e.g. "500mg").
    pub name: String,
    /// Variant price as a decimal string.
    pub price: String,
}

/// Read-only catalog access, as exposed to agents.
#[async_trait]
pub trait AgentCatalogPort: Send + Sync {
    /// Full-text search over active products.
    ///
    /// Returns at most `limit` products, ordered by relevance.
    async fn search(&self, query: &str, limit: i64) -> Result<Vec<AgentProduct>, AgentError>;

    /// Fetch one product by its slug.
    ///
    /// Returns `Ok(None)` when the slug does not resolve to a
    /// visible product, so the tool layer can distinguish "absent" from
    /// "backend broken" without inspecting error strings.
    async fn get_by_slug(&self, slug: &str) -> Result<Option<AgentProduct>, AgentError>;

    /// Autocomplete suggestions for a partial query.
    async fn suggest(&self, query: &str, limit: i64) -> Result<Vec<String>, AgentError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AgentProduct {
        AgentProduct {
            slug: "whey-isolate-1kg".into(),
            name: "Whey Isolate 1kg".into(),
            category: Some("Protein".into()),
            price_from: Some("34.99".into()),
            compare_at_price: Some("42.00".into()),
            image_url: Some("https://cdn.example/whey.jpg".into()),
            rating: Some("4.6".into()),
            review_count: 128,
            variants: vec![AgentVariant {
                name: "1kg".into(),
                price: "34.99".into(),
            }],
        }
    }

    #[test]
    fn serialization_omits_empty_optionals() {
        let json = serde_json::to_string(&sample()).unwrap();
        // Present fields survive.
        assert!(json.contains("\"slug\":\"whey-isolate-1kg\""));
        assert!(json.contains("\"review_count\":128"));
        // Absent ones are omitted rather than sent as null — agents treat a
        // null as "known to be missing" and a missing key as "unknown".
        let mut bare = sample();
        bare.category = None;
        bare.compare_at_price = None;
        bare.rating = None;
        bare.variants.clear();
        let json = serde_json::to_string(&bare).unwrap();
        assert!(!json.contains("null"));
        assert!(!json.contains("variants"));
    }

    #[test]
    fn prices_survive_as_exact_strings() {
        // A price of 0.1 + 0.2 must never appear as a float artifact.
        let p = AgentProduct {
            price_from: Some("12345678901234567890.123456789".into()),
            ..sample()
        };
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("12345678901234567890.123456789"));
        let back: AgentProduct = serde_json::from_str(&json).unwrap();
        assert_eq!(back.price_from.unwrap(), "12345678901234567890.123456789");
    }

    #[test]
    fn roundtrips_through_json() {
        let json = serde_json::to_string(&sample()).unwrap();
        let back: AgentProduct = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sample());
    }
}
