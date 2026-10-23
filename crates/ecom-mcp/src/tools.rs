//! The MCP tool surface: schemas + pure logic.
//!
//! Kept separate from the SDK binding (`server.rs`) so every decision an
//! agent can influence — limit clamping, truncation, not-found handling —
//! is unit-testable without a transport, a runtime, or a catalog.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::AgentError;
use crate::port::{AgentCatalogPort, AgentProduct, AllowanceCheckoutPort, AllowancePayload};

/// Hard ceiling on results per call.
///
/// Agents default to asking for "everything"; without a ceiling a single
/// tool call can serialize the whole catalog into a model's context.
pub const MAX_LIMIT: i64 = 50;

/// [`MAX_LIMIT`] as a `usize`, for slice operations.
///
/// Written as a literal rather than a cast: a 32-bit target could not hold
/// `i64::MAX`, and silence about that here would just move the surprise to
/// the truncation site. The two constants are checked to agree by a test.
pub const MAX_LIMIT_USIZE: usize = 50;

/// Convert a caller-supplied limit into a `usize` count, defensively.
///
/// The port takes `i64` (it mirrors the repos' `limit` columns), but slice
/// lengths are `usize`. Rather than cast-and-hope, saturate: a limit too
/// large for a `usize` becomes "no limit here", which the caller already
/// clamps, and a negative limit becomes zero rather than wrapping to a
/// 19-quintillion-element slice.
fn to_count(limit: i64) -> usize {
    usize::try_from(limit).unwrap_or(0)
}

/// Default page size when the caller does not specify one.
pub const DEFAULT_LIMIT: i64 = 10;

/// Arguments for `search_products`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Natural-language or keyword query. Empty returns the leading
    /// catalog entries rather than an error.
    pub query: String,
    /// Maximum results to return (1–50, default 10).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Result of `search_products`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    /// Products matching the query, best match first.
    pub products: Vec<AgentProduct>,
    /// How many were returned.
    pub count: usize,
    /// Whether results were cut at [`MAX_LIMIT`] — an agent should offer
    /// a narrower query rather than paginate (no cursor is exposed).
    pub truncated: bool,
}

/// Arguments for `get_product`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetProductArgs {
    /// Product slug, exactly as returned by `search_products`.
    pub slug: String,
}

/// Result of `get_product`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetProductResult {
    /// The product.
    pub product: AgentProduct,
}

/// Arguments for `suggest`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SuggestArgs {
    /// Partial query to complete.
    pub query: String,
    /// Maximum suggestions (1–50, default 5).
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Result of `suggest`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuggestResult {
    /// Suggested query strings, most relevant first.
    pub suggestions: Vec<String>,
    /// How many were returned.
    pub count: usize,
}

/// Arguments for `checkout_with_allowance`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct CheckoutWithAllowanceArgs {
    /// The order's secure token (the order to pay for). Tokens are
    /// issued when the order is created and are the only order
    /// reference an agent should ever hold.
    pub order_token: Uuid,
    /// The ACP allowance payload, verbatim from the issuer.
    pub allowance: AllowancePayload,
}

/// Result of `checkout_with_allowance`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckoutWithAllowanceResult {
    /// Stripe's `PaymentIntent` id. Hand back to the principal's
    /// wallet flow; never store it in conversation context longer than
    /// needed.
    pub payment_intent_id: String,
    /// The `PaymentIntent`'s client secret for the wallet confirmation
    /// step.
    pub client_secret: String,
    /// Charge amount in minor units.
    pub amount: i64,
    /// Lower-case ISO-4217 currency.
    pub currency: String,
}

/// Execute `checkout_with_allowance` against any checkout
/// implementation.
///
/// The validation here is only what an agent can fix by reformatting
/// its own arguments (blank fields). Every policy decision — the gate,
/// the session binding, the daily aggregate cap — belongs to the
/// admission site behind the port, which is also where the watchdog
/// alert fires.
///
/// # Errors
///
/// [`AgentError::InvalidArgument`] for blank required fields,
/// [`AgentError::Refused`] for an admission refusal (the message is
/// the refusal reason), [`AgentError::Unavailable`] if the admission
/// site fails.
pub async fn checkout_with_allowance(
    checkout: &dyn AllowanceCheckoutPort,
    args: &CheckoutWithAllowanceArgs,
) -> Result<CheckoutWithAllowanceResult, AgentError> {
    let p = &args.allowance;
    if p.checkout_session_id.trim().is_empty() {
        return Err(AgentError::InvalidArgument(
            "allowance.checkout_session_id must not be empty".into(),
        ));
    }
    if p.merchant_id.trim().is_empty() {
        return Err(AgentError::InvalidArgument(
            "allowance.merchant_id must not be empty".into(),
        ));
    }
    if p.expires_at.trim().is_empty() {
        return Err(AgentError::InvalidArgument(
            "allowance.expires_at must not be empty".into(),
        ));
    }
    if p.currency.trim().is_empty() {
        return Err(AgentError::InvalidArgument(
            "allowance.currency must not be empty".into(),
        ));
    }
    if p.max_amount <= 0 {
        return Err(AgentError::InvalidArgument(
            "allowance.max_amount must be positive".into(),
        ));
    }
    let payload = AllowancePayload {
        reason: p.reason.trim().to_string(),
        max_amount: p.max_amount,
        currency: p.currency.trim().to_lowercase(),
        checkout_session_id: p.checkout_session_id.trim().to_string(),
        merchant_id: p.merchant_id.trim().to_string(),
        expires_at: p.expires_at.trim().to_string(),
    };
    let outcome = checkout
        .checkout_with_allowance(args.order_token, &payload)
        .await?;
    Ok(CheckoutWithAllowanceResult {
        payment_intent_id: outcome.payment_intent_id,
        client_secret: outcome.client_secret,
        amount: outcome.amount,
        currency: outcome.currency,
    })
}

/// Clamp a caller-supplied limit into the tool's contract.
fn clamp_limit(requested: Option<i64>) -> i64 {
    match requested {
        None | Some(0) => DEFAULT_LIMIT,
        Some(n) if n < 0 => 1,
        Some(n) => n.min(MAX_LIMIT),
    }
}

/// Execute `search_products` against any catalog implementation.
///
/// # Errors
///
/// Returns [`AgentError::Unavailable`] if the catalog backend fails. An empty
/// result set is *not* an error — it is a valid answer meaning nothing matched.
pub async fn search_products(
    catalog: &dyn AgentCatalogPort,
    args: &SearchArgs,
) -> Result<SearchResult, AgentError> {
    let limit = clamp_limit(args.limit);
    let query = args.query.trim();
    let mut products = catalog.search(query, limit).await?;
    // Defense in depth: an implementation that ignores `limit` must still not
    // be able to blow out a model's context.
    let cap = to_count(MAX_LIMIT);
    let truncated = products.len() > cap;
    products.truncate(cap);
    Ok(SearchResult {
        count: products.len(),
        products,
        truncated,
    })
}

/// Execute `get_product`, mapping absence onto a typed error.
///
/// # Errors
///
/// [`AgentError::InvalidArgument`] for a blank slug,
/// [`AgentError::NotFound`] when the slug does not resolve, and
/// [`AgentError::Unavailable`] if the backend fails.
pub async fn get_product(
    catalog: &dyn AgentCatalogPort,
    args: &GetProductArgs,
) -> Result<GetProductResult, AgentError> {
    let slug = args.slug.trim();
    if slug.is_empty() {
        return Err(AgentError::InvalidArgument("slug must not be empty".into()));
    }
    let product = catalog
        .get_by_slug(slug)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("no product with slug '{slug}'")))?;
    Ok(GetProductResult { product })
}

/// Execute `suggest`.
///
/// # Errors
///
/// Returns [`AgentError::Unavailable`] if the catalog backend fails.
pub async fn suggest(
    catalog: &dyn AgentCatalogPort,
    args: &SuggestArgs,
) -> Result<SuggestResult, AgentError> {
    let limit = clamp_limit(args.limit).min(25);
    let suggestions = catalog.suggest(args.query.trim(), limit).await?;
    Ok(SuggestResult {
        count: suggestions.len(),
        suggestions,
    })
}

#[cfg(test)]
mod tests {
    use crate::port::AllowanceCheckoutOutcome;
    use async_trait::async_trait;
    /// A scripted checkout port for the pure-logic tests.
    struct ScriptedCheckout {
        outcome: Result<AllowanceCheckoutOutcome, AgentError>,
    }

    #[async_trait]
    impl AllowanceCheckoutPort for ScriptedCheckout {
        async fn checkout_with_allowance(
            &self,
            order_token: Uuid,
            _allowance: &AllowancePayload,
        ) -> Result<AllowanceCheckoutOutcome, AgentError> {
            assert!(!order_token.is_nil(), "the order token must arrive");
            self.outcome.clone()
        }
    }

    fn payload() -> AllowancePayload {
        AllowancePayload {
            reason: "one_time".into(),
            max_amount: 4200,
            currency: "gbp".into(),
            checkout_session_id: "cs_123".into(),
            merchant_id: "merchant_1".into(),
            expires_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    fn args() -> CheckoutWithAllowanceArgs {
        CheckoutWithAllowanceArgs {
            order_token: Uuid::new_v4(),
            allowance: payload(),
        }
    }

    #[tokio::test]
    async fn blank_fields_are_invalid_arguments_the_agent_can_fix() {
        let port = ScriptedCheckout {
            outcome: Err(AgentError::Unavailable("must not be reached".into())),
        };
        for mut bad in [args(), args(), args(), args(), args()] {
            bad.allowance.checkout_session_id = "  ".into();
            bad.allowance.merchant_id = String::new();
            bad.allowance.expires_at = " ".into();
            bad.allowance.currency = String::new();
            bad.allowance.max_amount = 0;
            // Each iteration only breaks ONE field; the others are valid, so
            // every single call here must be an InvalidArgument, never a
            // port call.
            let r = checkout_with_allowance(&port, &bad).await;
            assert!(matches!(r, Err(AgentError::InvalidArgument(_))));
        }
    }

    #[tokio::test]
    async fn refusal_travels_as_refused_not_unavailable() {
        let port = ScriptedCheckout {
            outcome: Err(AgentError::Refused(
                "allowance refused: DailyCapSpent(1)".into(),
            )),
        };
        let r = checkout_with_allowance(&port, &args()).await;
        assert!(matches!(r, Err(AgentError::Refused(_))));
    }

    #[tokio::test]
    async fn success_passes_the_outcome_through() {
        let port = ScriptedCheckout {
            outcome: Ok(AllowanceCheckoutOutcome {
                payment_intent_id: "pi_1".into(),
                client_secret: "cs_secret".into(),
                amount: 4200,
                currency: "gbp".into(),
            }),
        };
        let r = checkout_with_allowance(&port, &args()).await.unwrap();
        assert_eq!(r.payment_intent_id, "pi_1");
        assert_eq!(r.amount, 4200);
        assert_eq!(r.currency, "gbp");
    }

    use super::*;
    use crate::testing::FakeCatalog;

    #[test]
    fn the_two_caps_agree() {
        // MAX_LIMIT (i64, for the port) and MAX_LIMIT_USIZE (for slices) are
        // written separately to keep both readable; this keeps them honest.
        assert_eq!(to_count(MAX_LIMIT), MAX_LIMIT_USIZE);
    }

    #[test]
    fn to_count_never_wraps_a_negative() {
        assert_eq!(to_count(50), 50);
        assert_eq!(to_count(0), 0);
        // The failure this guards against: `as usize` turns -1 into a slice
        // length of 18 quintillion, which panics inside `truncate`.
        assert_eq!(to_count(-1), 0);
        assert_eq!(to_count(i64::MIN), 0);
    }

    #[test]
    fn clamp_enforces_the_contract() {
        assert_eq!(clamp_limit(None), DEFAULT_LIMIT);
        assert_eq!(clamp_limit(Some(0)), DEFAULT_LIMIT);
        assert_eq!(clamp_limit(Some(-5)), 1);
        assert_eq!(clamp_limit(Some(7)), 7);
        assert_eq!(clamp_limit(Some(9_999)), MAX_LIMIT);
    }

    #[tokio::test]
    async fn search_returns_products_and_count() {
        // Six products, three of them in the Protein category.
        let catalog = FakeCatalog::with_products(6);
        let out = search_products(
            &catalog,
            &SearchArgs {
                query: "protein".into(),
                limit: Some(5),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.count, 3, "three Protein products in the fixture");
        assert_eq!(out.products.len(), 3);
        assert!(!out.truncated);
    }

    #[tokio::test]
    async fn search_truncates_a_disobedient_backend() {
        // A backend that ignores `limit` must still be cut to MAX_LIMIT.
        let catalog = FakeCatalog::always_returns(120);
        let out = search_products(
            &catalog,
            &SearchArgs {
                query: "x".into(),
                limit: Some(200),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.products.len(), MAX_LIMIT_USIZE);
        assert!(out.truncated, "oversized result must flag truncation");
    }

    #[tokio::test]
    async fn search_does_not_truncate_at_exactly_the_cap() {
        let catalog = FakeCatalog::always_returns(MAX_LIMIT_USIZE);
        let out = search_products(
            &catalog,
            &SearchArgs {
                query: "x".into(),
                limit: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(out.products.len(), MAX_LIMIT_USIZE);
        assert!(!out.truncated);
    }

    #[tokio::test]
    async fn search_propagates_backend_failure_as_unavailable() {
        let catalog = FakeCatalog::failing();
        let err = search_products(
            &catalog,
            &SearchArgs {
                query: "whey".into(),
                limit: None,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AgentError::Unavailable(_)));
    }

    #[tokio::test]
    async fn get_product_rejects_a_blank_slug_without_touching_the_backend() {
        let catalog = FakeCatalog::with_products(1);
        let err = get_product(&catalog, &GetProductArgs { slug: "   ".into() })
            .await
            .unwrap_err();
        assert!(matches!(err, AgentError::InvalidArgument(_)));
        assert_eq!(catalog.calls(), 0, "backend must not be queried");
    }

    #[tokio::test]
    async fn get_product_maps_absence_to_not_found() {
        let catalog = FakeCatalog::with_products(1);
        let err = get_product(
            &catalog,
            &GetProductArgs {
                slug: "does-not-exist".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AgentError::NotFound(_)));
    }

    #[tokio::test]
    async fn get_product_returns_the_product() {
        let catalog = FakeCatalog::with_products(2);
        let slug = catalog.products()[0].slug.clone();
        let out = get_product(&catalog, &GetProductArgs { slug })
            .await
            .unwrap();
        assert!(!out.product.name.is_empty());
    }

    #[tokio::test]
    async fn suggest_caps_below_search_cap() {
        let catalog = FakeCatalog::always_suggests(40);
        let out = suggest(
            &catalog,
            &SuggestArgs {
                query: "whe".into(),
                limit: Some(50),
            },
        )
        .await
        .unwrap();
        assert_eq!(out.suggestions.len(), 25, "suggest is capped at 25");
    }

    #[tokio::test]
    async fn tool_results_are_valid_json_for_model_consumption() {
        let catalog = FakeCatalog::with_products(2);
        let out = search_products(
            &catalog,
            &SearchArgs {
                query: "protein".into(),
                limit: None,
            },
        )
        .await
        .unwrap();
        let json = serde_json::to_string(&out).unwrap();
        // Agents parse this; an empty or error payload breaks the turn.
        assert!(json.contains("\"products\""));
        assert!(json.contains("\"count\":2"));
        let back: SearchResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.count, 2);
    }

    /// The port must stay object-safe: the SDK binds it as `&dyn`.
    #[test]
    fn port_is_object_safe() {
        fn assert_object_safe(_: &dyn AgentCatalogPort) {}
        let _ = assert_object_safe;
    }
}
