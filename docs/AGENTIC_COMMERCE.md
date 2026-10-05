# Agentic commerce — the `ecom-mcp` surface

## What this is

`crates/ecom-mcp` exposes a storefront catalog to AI agents over the Model
Context Protocol. Three tools:

| Tool | Purpose |
|---|---|
| `search_products` | full-text catalog search, best match first |
| `get_product` | full detail for one product by slug |
| `suggest` | autocomplete for a partial query |

This is the **discovery half** of the Agentic Commerce Protocol (ACP) — the
open standard Stripe and OpenAI co-developed, spec `2026-04-17`. ACP binds
merchant checkout to MCP tool discovery, so an ACP-aware agent looks for
exactly this kind of server. Nothing else in the estate, and nothing in the
self-hosted Rust commerce category, ships an owned MCP surface.

## Read-only on purpose

There is no cart, no checkout, no payment authority. ACP's write half
requires delegated payment tokens and a fraud posture; a read-only seam
should not pretend to have either. Today an agent can find a product and read
an exact price. It cannot take money.

Cycles 2 and 3 take this further — see `ENGINEERING_LOOP.md`.

## Design decisions worth knowing

**A narrow port, not `CatalogPort`.** The engine's own `CatalogPort` carries
`sqlx::Error` and thirty methods. `AgentCatalogPort` has three methods and no
infrastructure types, so:

- brand repos can implement it against any backend,
- tool tests need no database,
- `sqlx` never appears in model-visible output.

`crates/ecom-http/src/agent_catalog.rs` is the only place the two worlds
meet, and it holds no policy — mapping only.

**Prices are strings, always.** The engine's `Money` rule (`Decimal`, never
`f64`) is enforced at the boundary an agent reads. A float round trip turns
`0.10` into `0.1` or worse; the wire form stays a string, and tests assert it
across the real protocol.

**Absent fields are omitted, not nulled.** An agent reads `null` as
"known to be missing" — including "free". Absent means unknown.

**Failures are tool-level, not protocol-level.** MCP distinguishes a malformed
request from a valid request whose tool could not satisfy it. Every failure
here is the second kind: `Ok` with `is_error: true` and a readable body
(`product_not_found`, `invalid_argument`, `catalog_unavailable`). A protocol
error makes most clients abort the turn.

**The result cap is enforced on our side.** Agents ask for "everything". A
`MAX_LIMIT` of 50 plus a `truncated` flag means one tool call cannot flood a
context window, and the agent is told to narrow rather than paginate.

**Inactive products are invisible.** `get_by_slug` returns `None` for them,
indistinguishable from absence — otherwise an agent enumerates the
unpublished catalog for free.

## Using it

```rust
use std::sync::Arc;
use ecom_http::agent_catalog::AgentCatalogAdapter;
use ecom_http::state::AppState;
use ecom_mcp::CommerceServer;

// In the engine:
let server = CommerceServer::new(Arc::new(AgentCatalogAdapter::new(
    state.product_repo().clone(),
)));
```

Then serve it over any `rmcp` transport:

```rust
use rmcp::ServiceExt;
use rmcp::transport::stdio;

let service = server.serve(stdio()).await?;
service.waiting().await?;
```

## Testing

```
cargo nextest run -p ecom-mcp --all-features    # 52 tests
```

Two layers, and the second one earns its keep:

1. **Unit** (`src/tools.rs`, `src/server.rs`) — limit clamping, truncation of
   a backend that ignores `limit`, error mapping, JSON shape.
2. **Protocol round trip** (`tests/protocol.rs`) — a real `rmcp` *client* over
   an in-memory duplex. This is the layer that catches integration faults: the
   first version of this suite passed 39/52 with an **empty tool list** and
   `METHOD_NOT_FOUND` on every call, because `#[tool_handler]` was missing.
   No amount of calling the tool functions directly would have noticed.

`FakeCatalog` (behind the `testing` feature, not `cfg(test)`) exists so brand
repos and integration suites can stand up a stub catalog too.

## Pin discipline

`rmcp` is exact-pinned to `=3.5.0`. It releases weekly (3.2.0 on Aug 31 →
3.5.0 on Sep 28), and CVE-2026-63128 affected its *stateful* Streamable HTTP
server until 2.0.0. A semver range would quietly reintroduce the floor.

## References

- MCP specification — <https://modelcontextprotocol.io/specification/2026-07-28>
- rmcp — <https://github.com/modelcontextprotocol/rust-sdk>
- ACP — <https://www.agenticcommerce.dev/> (Apache-2.0, Stripe + OpenAI)
- Instant Checkout launch — <https://stripe.com/newsroom/news/stripe-openai-instant-checkout>
