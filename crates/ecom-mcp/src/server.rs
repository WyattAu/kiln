//! The rmcp binding: a thin, mechanical layer over [`crate::tools`].
//!
//! Nothing here decides anything. It converts tool calls into `tools::*`
//! calls and `AgentError` into MCP responses. All policy lives in `tools`
//! precisely so this file can stay small enough to audit against the SDK's
//! changing API (rmcp ships weekly).
//!
//! ## Why failures are tool-level, not protocol-level
//!
//! MCP distinguishes two error channels. A *protocol* error
//! (`Err(ErrorData)`) means the call was malformed at the JSON-RPC level. A
//! *tool-level* error (`Ok` with `is_error: true`) means the request was
//! valid, reached the tool, and the tool could not satisfy it.
//!
//! Every failure here is the second kind. An agent asking for a product
//! that does not exist needs to *read* "not found, try another slug" and
//! recover: not have its call rejected as a protocol violation, which most
//! clients surface to the user as an opaque error and abort the turn on.

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};

use crate::error::AgentError;
use crate::port::{AgentCatalogPort, AllowanceCheckoutPort, RefusingCheckout};
use crate::tools::{CheckoutWithAllowanceArgs, GetProductArgs, SearchArgs, SuggestArgs};

/// Server instructions shown to agents at initialize time.
///
/// This is the only place an agent is told *how* to shop here, so it states
/// the real constraints rather than marketing: prices are strings, failures
/// arrive as readable payloads, and truncated results need a narrower query.
const INSTRUCTIONS: &str = "Commerce catalog access for this storefront.

Capabilities:
- search_products: full-text product search, best match first.
- get_product: full detail for one product by the slug returned from search.
- suggest: autocomplete for a partial query.
- checkout_with_allowance: pay for an order with an ACP allowance the
  issuer delegated to you. Refusals state the reason: the allowance's
  bounds, the checkout session it is bound to, or the storefront's
  daily allowance limit.

Constraints:
- The catalog tools are read-only. The ONE mutation is
  checkout_with_allowance, and only through an allowance that passes
  every bound it was issued with. If it refuses, do not retry the same
  call: the refusal states what would have to change.
- Prices are decimal STRINGS (e.g. '34.99'), never floats: parse, do
  not assume a numeric type.
- If a search returns truncated=true, ask a narrower question rather
  than assuming you have seen the whole catalog.
- A failed tool call returns {error, message} where error is one of
  product_not_found, invalid_argument, catalog_unavailable,
  payment_refused. Recover by re-searching or narrowing; a
  payment_refused is a policy decision, not a protocol fault.";

/// The MCP server: a catalog port plus a checkout port plus its tool
/// router.
#[derive(Clone)]
pub struct CommerceServer {
    catalog: Arc<dyn AgentCatalogPort>,
    checkout: Arc<dyn AllowanceCheckoutPort>,
    tool_router: ToolRouter<Self>,
}

impl CommerceServer {
    /// Build a server over any catalog and checkout implementation.
    ///
    /// Embedders not enabling agent checkout pass
    /// `Arc::new(RefusingCheckout)`: the tool stays listed and refuses
    /// with a typed reason, so an agent is told the capability exists
    /// but is closed here, rather than left to guess.
    pub fn new(
        catalog: Arc<dyn AgentCatalogPort>,
        checkout: Arc<dyn AllowanceCheckoutPort>,
    ) -> Self {
        Self {
            catalog,
            checkout,
            tool_router: Self::tool_router(),
        }
    }

    /// Build a strictly read-only server: the checkout tool refuses
    /// every call with a typed reason.
    #[must_use]
    pub fn new_read_only(catalog: Arc<dyn AgentCatalogPort>) -> Self {
        Self::new(catalog, Arc::new(RefusingCheckout))
    }

    /// The underlying catalog, for embedding in a larger server.
    #[must_use]
    pub fn catalog(&self) -> &Arc<dyn AgentCatalogPort> {
        &self.catalog
    }

    /// The checkout port, for embedding in a larger server.
    #[must_use]
    pub fn checkout(&self) -> &Arc<dyn AllowanceCheckoutPort> {
        &self.checkout
    }

    /// The registered tool router, for introspection (registry listings,
    /// tests, or embedding these tools into a larger server).
    #[must_use]
    pub const fn router(&self) -> &ToolRouter<Self> {
        &self.tool_router
    }
}

impl std::fmt::Debug for CommerceServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The router is not Debug; the catalog deliberately is not either
        // (it may hold a pool). Report the shape, not the state.
        f.debug_struct("CommerceServer").finish_non_exhaustive()
    }
}

#[tool_router]
impl CommerceServer {
    /// Search active products by keyword or natural language.
    #[tool(
        description = "Search the product catalog. Returns products with slug, name, category, \
                        price_from (decimal string), image, rating and buyable variants. \
                        Best match first. Set truncated=true means results were cut at 50: \
                        narrow the query rather than assuming full coverage."
    )]
    async fn search_products(
        &self,
        Parameters(args): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        match crate::tools::search_products(self.catalog.as_ref(), &args).await {
            Ok(result) => encode(result),
            Err(err) => Ok(tool_error(&err)),
        }
    }

    /// Fetch one product by slug.
    #[tool(
        description = "Get full detail for a single product by its slug. Includes all buyable \
                        variants with prices as decimal strings. Returns product_not_found if \
                        the slug does not resolve: use search_products to obtain valid slugs."
    )]
    async fn get_product(
        &self,
        Parameters(args): Parameters<GetProductArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        match crate::tools::get_product(self.catalog.as_ref(), &args).await {
            Ok(result) => encode(result),
            Err(err) => Ok(tool_error(&err)),
        }
    }

    /// Autocomplete a partial query.
    #[tool(
        description = "Complete a partial query into suggested search terms. Use when a \
                        shopper's wording is uncertain, before running a full search."
    )]
    async fn suggest(
        &self,
        Parameters(args): Parameters<SuggestArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        match crate::tools::suggest(self.catalog.as_ref(), &args).await {
            Ok(result) => encode(result),
            Err(err) => Ok(tool_error(&err)),
        }
    }

    /// Pay for an order with an ACP allowance.
    #[tool(
        description = "Pay for one order with an ACP allowance the issuer delegated to you. The allowance is validated against every bound it was issued with: amount ceiling, currency, expiry, checkout session, merchant, and the storefront's daily allowance limit. On refusal the error message states the reason: do not retry the identical call, the refusal is policy. On success, hand payment_intent_id and client_secret to the principal's wallet confirmation flow."
    )]
    async fn checkout_with_allowance(
        &self,
        Parameters(args): Parameters<CheckoutWithAllowanceArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        match crate::tools::checkout_with_allowance(self.checkout.as_ref(), &args).await {
            Ok(result) => encode(result),
            Err(err) => Ok(tool_error(&err)),
        }
    }
}

/// Serialize a success payload as structured content.
///
/// These types are plain structs of strings and integers, so serialization
/// cannot fail in practice: but a handler must never panic, and dropping the
/// body silently would hand the agent an empty result with a success code.
/// A failure here is a genuine server fault, so it is a protocol error.
fn encode<T: serde::Serialize>(value: T) -> Result<CallToolResult, rmcp::ErrorData> {
    serde_json::to_value(value)
        .map(CallToolResult::structured)
        .map_err(|e| {
            rmcp::ErrorData::new(
                rmcp::model::ErrorCode::INTERNAL_ERROR,
                format!("failed to encode tool result: {e}"),
                None,
            )
        })
}

/// Render a tool failure the agent can read and recover from.
fn tool_error(err: &AgentError) -> CallToolResult {
    CallToolResult::structured_error(err.to_payload())
}

// `#[tool_handler]` is what actually wires the router into the protocol:
// without it, `list_tools` returns an empty list and every `call_tool` is
// answered with METHOD_NOT_FOUND: the server looks alive and serves nothing.
#[tool_handler(router = Self::tool_router())]
impl ServerHandler for CommerceServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeCatalog;

    fn server() -> CommerceServer {
        CommerceServer::new_read_only(Arc::new(FakeCatalog::with_products(6)))
    }

    #[test]
    fn advertises_tool_capability() {
        let cfg = server().get_info();
        assert!(
            cfg.capabilities.tools.is_some(),
            "tools capability must be advertised or clients see an empty server"
        );
    }

    #[test]
    fn instructions_state_the_real_constraints() {
        let cfg = server().get_info();
        let instructions = cfg.instructions.unwrap_or_default();
        // An agent must learn prices are strings, results can truncate,
        // that the catalog tools are read-only and the one mutation is
        // allowance-gated, and how to read a failure (including the
        // payment_refused policy channel). These are the things that
        // produce a bad agent turn.
        assert!(instructions.contains("decimal STRINGS"));
        assert!(instructions.contains("truncated"));
        assert!(instructions.contains("The catalog tools are read-only"));
        assert!(instructions.contains("checkout_with_allowance"));
        assert!(instructions.contains("payment_refused"));
        assert!(instructions.contains("product_not_found"));
    }

    #[test]
    fn router_lists_exactly_the_pinned_tools() {
        let names: Vec<String> = server()
            .router()
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        // The scope contract (FRAUD-POSTURE.md, Tier 1 checklist): this
        // server is the read-only catalog surface plus the
        // allowance-gated checkout: never a general payment tool. The
        // fourth tool is the owner-approved deliberate upgrade (cycle
        // 11): the one mutation, through an allowance that passes every
        // bound it was issued with. A new tool here is a posture
        // change: update FRAUD-POSTURE.md's checklist with the estate
        // owner BEFORE this assertion, not after.
        let mut names = names;
        names.sort();
        assert_eq!(
            names,
            [
                "checkout_with_allowance",
                "get_product",
                "search_products",
                "suggest",
            ],
            "the MCP tool surface changed: payment-capable tools are \
             posture-gated (FRAUD-POSTURE.md Tier 1 checklist)"
        );
    }

    #[test]
    fn every_tool_has_a_description_and_input_schema() {
        for tool in server().tool_router.list_all() {
            let desc = tool.description.unwrap_or_default();
            assert!(
                !desc.is_empty(),
                "tool {} has no description: agents skip undocumented tools",
                tool.name
            );
            assert!(
                !tool.input_schema.is_empty(),
                "tool {} must expose an object input schema",
                tool.name
            );
        }
    }

    #[test]
    fn search_schema_documents_query_and_limit() {
        let tools = server().tool_router.list_all();
        let search = tools
            .iter()
            .find(|t| t.name == "search_products")
            .expect("search_products registered");
        let schema = serde_json::to_string(&search.input_schema).unwrap();
        assert!(schema.contains("query"));
        assert!(schema.contains("limit"));
        // The doc comment is the agent's only guidance on the cap.
        assert!(schema.contains("50"), "cap must be in the input schema");
    }

    #[tokio::test]
    async fn search_tool_returns_structured_payload() {
        let s = server();
        let result = s
            .search_products(Parameters(SearchArgs {
                query: "protein".into(),
                limit: Some(2),
            }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false));
        let body = result
            .structured_content
            .expect("structured content required");
        assert_eq!(body["count"], 2);
        assert_eq!(body["products"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn unknown_slug_is_a_readable_tool_error_not_a_protocol_error() {
        let s = server();
        let result = s
            .get_product(Parameters(GetProductArgs {
                slug: "nope".into(),
            }))
            .await
            .expect("must not surface as a protocol error");
        assert_eq!(result.is_error, Some(true));
        let body = result.structured_content.unwrap();
        assert_eq!(body["error"], "product_not_found");
        assert!(body["message"].as_str().unwrap().contains("nope"));
    }

    #[tokio::test]
    async fn blank_slug_is_rejected_without_a_backend_call() {
        let catalog = Arc::new(FakeCatalog::with_products(1));
        let s = CommerceServer::new_read_only(catalog.clone());
        let result = s
            .get_product(Parameters(GetProductArgs { slug: "  ".into() }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(catalog.calls(), 0, "backend must not be queried");
    }

    #[tokio::test]
    async fn backend_failure_reaches_the_agent_as_catalog_unavailable() {
        let s = CommerceServer::new_read_only(Arc::new(FakeCatalog::failing()));
        let result = s
            .search_products(Parameters(SearchArgs {
                query: "x".into(),
                limit: None,
            }))
            .await
            .expect("a dead backend is a tool error, not a protocol fault");
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.unwrap()["error"],
            "catalog_unavailable"
        );
    }

    #[tokio::test]
    async fn suggest_tool_returns_count() {
        let s = server();
        let result = s
            .suggest(Parameters(SuggestArgs {
                query: "pro".into(),
                limit: Some(2),
            }))
            .await
            .unwrap();
        assert_eq!(result.structured_content.unwrap()["count"], 2);
    }

    #[test]
    fn debug_impl_does_not_leak_state() {
        let rendered = format!("{:?}", server());
        assert!(rendered.contains("CommerceServer"));
    }
}
