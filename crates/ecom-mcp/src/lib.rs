//! # ecom-mcp
//!
//! Model Context Protocol surface for the commerce engine.
//!
//! Agents (`ChatGPT`, `Claude`, or anything speaking `MCP`) get read-only
//! access to the storefront catalog through three tools: `search_products`,
//! `get_product`, and `suggest`. This is the discovery half of the
//! Agentic Commerce Protocol (Stripe/OpenAI, spec 2026-04-17), which binds
//! merchant checkout to MCP tool discovery — ACP-aware agents look for a
//! server exactly like this one.
//!
//! ## Deliberate scope
//!
//! Read-only. There is no cart, no checkout, and no payment authority here.
//! ACP's write half requires delegated payment tokens and a fraud posture
//! that a read-only seam should not pretend to have. Until that lands, an
//! agent can find a product and get an exact price string; it cannot take
//! money.
//!
//! ## Integration shape
//!
//! Implement [`AgentCatalogPort`] over your data, wrap it in
//! [`CommerceServer`], and serve it over stdio (or any rmcp transport):
//!
//! ```no_run
//! use std::sync::Arc;
//! use ecom_mcp::{AgentCatalogPort, CommerceServer};
//!
//! # async fn demo(catalog: Arc<dyn AgentCatalogPort>) -> Result<(), Box<dyn std::error::Error>> {
//! let server = CommerceServer::new_read_only(catalog);
//! let service = rmcp::service::ServerHandler::get_info(&server);
//! # let _ = service;
//! # Ok(())
//! # }
//! ```
//!
//! In the engine itself the Postgres-backed adapter lives in `ecom-http`,
//! which bridges its own `CatalogPort` onto [`AgentCatalogPort`]. Brand repos
//! can substitute any implementation — the seam is the contract, not Postgres.

// Lints come from `[workspace.lints]` via `[lints] workspace = true` in
// Cargo.toml — the same table every other crate inherits. Do not add
// crate-level pedantic settings here: that would silently re-enable lints
// the workspace deliberately allows (must_use_candidate, missing_errors_doc).
#![warn(missing_docs)]

pub mod error;
pub mod port;
pub mod server;
pub mod tools;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use error::AgentError;
pub use port::{
    AgentCatalogPort, AgentProduct, AgentVariant, AllowanceCheckoutOutcome, AllowanceCheckoutPort,
    AllowancePayload, RefusingCheckout,
};
pub use server::CommerceServer;
pub use tools::{GetProductArgs, SearchArgs, SearchResult, SuggestArgs, SuggestResult};

/// Crate version, surfaced in the MCP server's implementation metadata.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
