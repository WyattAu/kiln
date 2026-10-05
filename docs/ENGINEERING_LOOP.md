# Engineering Loop — method & ledger

A continuous cycle now that the core platform is feature-complete. Each
cycle runs the same five phases; nothing enters implementation without a
research note or a verified user/vendor signal.

## The loop

1. **ANALYZE** — current gaps + competitive scan + **RESEARCH STEP**:
   pull papers, protocol specs, and release-notes from the field
   (agentic commerce, retrieval, Postgres, distributed systems) and
   extract what is applicable to a self-hosted Rust commerce kernel.
2. **ROADMAP** — rank candidates by (user value × dogfood value) / risk.
   Declare scope for the cycle in this file.
3. **IMPLEMENT** — build behind the existing gate discipline.
4. **TEST/VERIFY** — fmt → clippy `-D warnings` → nextest → chain tests
   → commerce-only compile → boot smoke. No exceptions.
5. **RECORD** — append the cycle result to the ledger below, name the
   next cycle, repeat.

## Dogfood rule

Any new capability ships as a crate the rest of the estate can consume
(published or workspace-exact-pinned). New repos are created when a
capability deserves standalone life. The estate composes or it doesn't
ship.

## Research sources (rotating)

- Model Context Protocol spec + Rust SDK (`rmcp`)
- Agentic Commerce Protocol (Stripe/OpenAI, 2025+) — checkouts inside
  agent conversations
- Retrieval: BM25/dense hybrid + reciprocal rank fusion (RRF), pgvector
  & ParadeDB `pg_search` release notes
- PostgreSQL major-version release notes (18: async I/O, skip scan)
- QuestHive + estate repos (internal dogfood signals)

## Cycle 1 — scope (declared 2026-10-05)

**Theme:** agentic commerce surface (`ecom-mcp` crate).

**Research findings driving it**

- `rmcp` 3.5.0 (2026-09-28) is the official SDK, on spec `2026-07-28`,
  releasing weekly — treat it as a fast-moving dependency: exact-pin it.
- CVE-2026-63128 affects rmcp's *stateful Streamable HTTP* server, fixed in
  2.0.0 → floor is 2.0.0; stdio/Streamable-HTTP stateless only until the
  advisory is re-verified against our version.
- ACP (`agenticcommerce.dev`, Apache-2.0, spec 2026-04-17, Stripe+OpenAI)
  is **MCP-native by design** — it binds checkout to MCP tool discovery.
  That is the wedge: no peer ships an owned MCP surface in a self-hosted
  Rust commerce kernel.
- ACP splits cleanly into a *read* half (product feed/discovery) and a
  *write* half (delegated payment tokens, checkout session). Cycle 1 ships
  the read half only — it is safe to expose, needs no payment authority,
  and is what agent discovery actually requires to start.

**In scope**

1. `crates/ecom-mcp` — new workspace crate. Narrow, brand-agnostic
   `AgentCatalogPort` seam (the engine's own `CatalogPort` is adapted onto
   it), MCP tools: `search_products`, `get_product`, `suggest`,
   `tenant_info`. Pure tool logic is testable without the SDK; the SDK is a
   thin binding layer only.
2. Adapter in `ecom-http` (`adapters.rs`) bridging `CatalogPort` →
   `AgentCatalogPort`, following the existing hexagonal rule.
3. Tests: in-memory fake catalog, tool-schema assertions, full MCP round
   trip through the SDK transport, error mapping (not-found → tool error).

**Out of scope (named for later cycles)**

- HTTP mount + agent auth + tenant scoping → Cycle 2 (needs the auth
  decision, not just the code).
- Cart + delegated checkout per ACP → Cycle 3 (payment authority, fraud).
- Hybrid retrieval (BM25/RRF) and embedding recommendations → Cycles 4–5.

## Cycle 1 — result

Shipped `crates/ecom-mcp` (52 tests) + the `ecom-http` adapter (6 tests).
Design and usage: `docs/AGENTIC_COMMERCE.md`.

Gates: fmt clean, workspace clippy clean, `ecom-mcp` 52/52, `ecom-http`
`agent_catalog` 6/6, full workspace suite — see ledger below.

**The finding worth carrying forward:** the protocol round-trip test
(`tests/protocol.rs`) caught a fault that 39 passing unit tests could not. With
`#[tool_handler]` missing, the server advertised the tools capability, every
tool function worked when called directly, and an `rmcp` client over a duplex
got an empty `tools/list` and `METHOD_NOT_FOUND` on every call. **A seam that
is only ever tested from one side is not tested.** Any future transport-level
surface gets a real-client suite in its first cycle, not after an incident.

## Cycle 2 — scope (declared 2026-10-05)

**Theme:** serve the agent surface over HTTP, with auth and tenant scoping.

Research direction: ACP's `authentication` clause and the delegated-payment
model — what an agent credential must be able to prove, and what it must never
be able to do. Also MCP's Streamable HTTP transport as an alternative to
stdio for a hosted merchant, and the rmcp advisory history for the HTTP path.

Open questions to resolve in analysis, not implementation:

- Is the agent surface public (discovery is a growth channel) or
  authenticated? ACP assumes the merchant approves; a bearer token scoped to
  *read* is likely the honest answer.
- Per-tenant isolation: `CatalogPort` has no tenant concept today, so a
  multi-tenant deployment of this surface has an unanswered scoping question.
- Streamable HTTP in stateless mode only, given the CVE-2026-63128 history?

## Cycle ledger

| Cycle | Theme | Research input | Outcome |
|---|---|---|---|
| 1 | Agentic commerce: `ecom-mcp` crate | MCP spec 2026-07-28, rmcp 3.5.0, ACP 2026-04-17 | ✅ 58 tests, fmt/clippy clean |
| 2 | Agent surface over HTTP + auth | ACP auth clause, MCP HTTP transport, rmcp advisories | pending |
