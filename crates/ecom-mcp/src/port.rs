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
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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

/// The ACP allowance payload, verbatim as the issuer handed it to the
/// agent. The admission site validates it against the estate's own
/// configuration; the agent never pre-digests it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AllowancePayload {
    /// ACP `reason`. Only `one_time` is meaningful today; unknown
    /// reasons are refused downstream, never defaulted.
    pub reason: String,
    /// ACP `max_amount` in minor units (the protocol's one bare
    /// integer; precision is why it never becomes a float here).
    pub max_amount: i64,
    /// Lower-case ISO-4217 code.
    pub currency: String,
    /// The checkout session this allowance is bound to.
    pub checkout_session_id: String,
    /// The merchant the allowance was issued by.
    pub merchant_id: String,
    /// RFC 3339 hard expiry.
    pub expires_at: String,
}

/// The outcome of an accepted allowance-gated checkout: what the agent
/// needs to hand back to its principal (or to render progress), and
/// nothing about the payment pipeline's internals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowanceCheckoutOutcome {
    /// Stripe's `PaymentIntent` id.
    pub payment_intent_id: String,
    /// The `PaymentIntent`'s client secret for the confirmation step.
    pub client_secret: String,
    /// Charge amount in minor units.
    pub amount: i64,
    /// Lower-case ISO-4217 currency.
    pub currency: String,
}

/// The allowance-gated checkout seam: the one mutation agents can ask
/// for, and only through an allowance that passes every bound.
///
/// Implementations forward to the engine's admission site, which owns
/// the decision. An implementor that does not enable agent checkout
/// should refuse in [`AllowanceCheckoutPort::checkout_with_allowance`]
/// (or embed [`RefusingCheckout`]) rather than omit the port: the
/// refusal is information the agent can act on.
#[async_trait]
pub trait AllowanceCheckoutPort: Send + Sync {
    /// Forward one presented allowance to the admission site.
    ///
    /// Implementations must not make policy here: the decision (and
    /// the watchdog alert on refusal) belongs to the admission
    /// pipeline this port forwards into.
    async fn checkout_with_allowance(
        &self,
        order_token: Uuid,
        allowance: &AllowancePayload,
    ) -> Result<AllowanceCheckoutOutcome, AgentError>;
}

/// The fail-closed default: refuses every allowance checkout.
///
/// Present so that omitting the capability is an explicit embedder
/// choice with a typed answer, never a compile error to work around.
pub struct RefusingCheckout;

#[async_trait]
impl AllowanceCheckoutPort for RefusingCheckout {
    async fn checkout_with_allowance(
        &self,
        _order_token: Uuid,
        _allowance: &AllowancePayload,
    ) -> Result<AllowanceCheckoutOutcome, AgentError> {
        Err(AgentError::Refused(
            "allowance checkout is not enabled on this server".into(),
        ))
    }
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
