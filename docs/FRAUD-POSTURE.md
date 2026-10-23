# FRAUD-POSTURE: the decision set for wiring `ecom_core::allowance` to a live payment path

Status: **APPROVED** (Tier 1, estate-owner sign-off 2026-10-20). Until signed, the AGENTS.md rule
holds: the allowance is a value, not a capability; nothing spends it.

## The decision this document requests

Whether to wire `ecom_core::allowance` (ACP delegated payment
allowances) to a live payment path: the ecom-mcp checkout tool, the
ACP protocol handler, or the Stripe PaymentIntent with a delegated
token. Wiring it means an AI agent can spend a customer's money.

## The threat model this posture addresses

| Threat | Vector | Control (tier) |
|---|---|---|
| Agent runaway | An agent loops purchases until the allowance drains | Per-allowance one-time consumption (T1: hard expiry + one-time reason); the existing idempotency key on the checkout (T1: already present) |
| Stolen delegated token | The token is copied and replayed | Per-allowance TTL + checkout-session binding (T1: already in the type); revocation channel (T2: not built) |
| Fraudulent customer | The customer disputes a legitimate agent purchase | The existing fraud_engine scoring on the checkout path (T1: already runs); chargeback data feeds (T2: not built) |
| Agent runaway: aggregate | Many agents, each within caps, aggregate exposure grows | Per-user daily aggregate cap (T1: not built, see gaps); portfolio cap (T2) |
| PSP-level abuse | The PSP's own fraud system rejects after our accept | The PSP's chargeback/fraud feed (T2: not built); the accept-then-reconcile model absorbs this |

## The tiers

### Tier 0 (current state)

The allowance is a value: typed, fail-closed, spec'd, unused. Zero
exposure because zero capability.

### Tier 1 (minimal viable: recommended for first live wiring)

1. One-time consumption: the allowance is consumed atomically at the
   first successful charge (the idempotency key on the checkout
   already enforces this at the HTTP layer).
2. The existing fraud_engine scoring runs on the checkout path:
   points-based, thresholds documented, the same gate every
   non-agent purchase passes.
3. Per-user daily aggregate cap: a new column + a query. This is the
   only new enforcement point (the rest is wiring existing pieces).
4. Hard expiry: already in the type (no new work).
5. Watchdog alert: the existing Telegram alert on failed webhooks
   extends to allowance rejections.

### Tier 2 (production-scale: deferred)

1. Revocation list: a customer revokes an agent mid-flight; the
   revocation propagates to all unexpired allowances for that agent.
2. Velocity features in fraud_engine: purchase frequency, amount
   deviation from the user's history.
3. PSP chargeback feed: the PSP reports chargebacks back into
   fraud_engine's scoring.

## The gaps Tier 1 does NOT close

1. Aggregate portfolio exposure: many users, each with a valid
   allowance, each within their per-user cap: the aggregate is
   unbounded. Acceptable for a single-tenant deployment with
   a handful of users; unacceptable at scale.
2. Revocation: a customer can say "expire my allowance" (the hard
   expiry does this eventually) but cannot say "revoke NOW" (no
   channel). The allowance's one_time reason limits the blast
   radius.
3. Chargeback liability: the PSP decides; the estate absorbs the
   chargeback cost. This is a business decision, not a technical
   one.

## The sign-off

- [x] Estate owner approves Tier 1 (2026-10, recorded in
      `RESEARCH_LOOP` cycle 9 conclusion)
- [x] The per-user daily aggregate cap value is set: 1
      allowance/day/order-email, matching ACP's one_time reason
      (landed cycle 10 iteration 3: `StripeRepo::
      count_allowance_payments_for_email_today`, migration 1790000246,
      live test `ecom-db/tests/allowance_cap.rs`, spec mirror
      `Omni.Allowance`'s `dailyCapAdmits`)
- [x] The ecom-mcp checkout tool is scoped to read-only + the
      allowance-gated checkout, not a general payment tool: enforced
      by `ecom-mcp/src/server.rs`'s `router_lists_exactly_the_three_tools`,
      which pins the tool surface to the read-only set and fails any
      addition until this checklist is revisited with the estate
      owner
- [x] The MCP tool (2026-10, cycle 11 iteration 2):
      `checkout_with_allowance` is the fourth listed tool, backed by an
      `AllowanceCheckoutPort` whose ecom-http adapter forwards into the
      same admission pipeline the REST route uses (one admission, two
      front doors). The scope-contract test pins the four-tool surface;
      embedders without checkout pass `RefusingCheckout`, which refuses
      with a typed reason
- [x] The live wiring (2026-10, cycle 11 iteration 1): the admission
      site `POST /payments/stripe/create-allowance-intent` exists
      (`ecom-http/src/routes/stripe.rs`): core gate
      (`Allowance::check`), order-side session binding via
      `checkout_sessions.converted_order_id`, the per-user daily
      aggregate cap (`ALLOWANCE_DAILY_CAP` = 1), the
      `allowance_session_id` marker, and the watchdog alert on every
      rejection. Inert until `acp_merchant_id` is configured (empty =
      every allowance refused); the MCP tool surface is still
      read-only until iteration 2 adds the agent-facing tool
