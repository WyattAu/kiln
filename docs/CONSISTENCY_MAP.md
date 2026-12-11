# The Consistency Boundary Map

Every transaction path in the engine, labelled with the weakest
consistency level that preserves its invariant: and the mechanism that
delivers it. Grounded in Bailis et al., *Highly Available Transactions:
Virtues and Limitations* (VLDB 2013): coordination is a cost, and the
art is spending it only where an invariant would otherwise break.
Jepsen's consistency-model taxonomy supplies the vocabulary.

The map is the anti-over-engineering document AND the under-engineering
alarm: if a path here labels itself `serializable` but its code lost the
lock, the map is how the regression gets noticed. If a new path needs
more than the map gives it, the upgrade is deliberate, not accidental.

| Path | Invariant | Mechanism | Level (Jepsen) |
|---|---|---|---|
| Stock reservation | never oversell a batch | single-tx `FOR UPDATE` row locks + timeout worker | serializable (per batch) |
| Order payment transition | one payment → one `paid` transition | `UPDATE ... WHERE status='pending_payment' FOR UPDATE SKIP LOCKED` + outbox insert | serializable (per order) |
| Refund admission | sum of refunds ≤ captured | per-order advisory lock + in-tx re-read | serializable (per order) |
| Loyalty redemption | balance never negative | `FOR UPDATE` on the account row + in-tx check | serializable (per account) |
| Webhook receipts | each event processed at most once; never un-recorded | `claim`/`commit`/`abort` receipt ledger (`Omni.Webhook`) | monotonic-claims (per event) |
| Checkout idempotency | one execution per key; lease for the In-flight state | idempotency store + lease (`Omni.Idempotency`) | monotonic-claims (per key) |
| Invoice delivery | one invoice per paid order | `invoice_claimed_at` lease + idempotent send | monotonic-claims (per order) |
| Checkout sessions | cart persists, expires | KV rows with expiry | read-committed (no invariant beyond expiry) |
| Catalog reads | fresh-enough listing | 5-min isolate cache, fail-open to client fetch | eventually consistent |
| Search | fresh-enough index | Postgres tsvector (same-instance writes) | read-committed |
| FX quote at checkout | fail-closed on stale/fallback | quote gate (`Omni.Fx`) + 30-min order lock (`Omni.Fx` lock window) | bounded-freshness |
| Store credit / creator earnings | credit never negative; one commission per order | CAS guards + transactional existence check | serializable (per account) |
| Email/confirmation delivery | at-least-once, never un-receipted | outbox + sweeper (`Omni.Webhook` model) | at-least-once effects |
| Background job dispatch | at-least-once, bounded retries, dead-letter after ceiling | `MAX_RETRIES` ceiling + dead-letter queue + exponential backoff (`Omni.JobQueue`) | at-least-once effects, bounded attempts |

## The rules the map encodes

1. **Row locks for per-object invariants.** Loyalty, stock, refunds,
   payment transitions: each guards one object's invariant inside one
   transaction. Bailis: per-object serializability gives the invariant
   without cluster-wide coordination.
2. **Leases where a claimant can die.** Invoice delivery and idempotent
   checkout: the In-flight state needs a liveness bound or a crash holds
   the claim forever (Gray & Cheriton 1989).
3. **Receipt ledgers where effects must be exactly-once.** Webhooks,
   confirmations, invoices: at-least-once delivery + a monotone receipt
   set = exactly-once effects.
4. **Read-committed everywhere else.** Catalog, search, sessions: no
   invariant to break, so no coordination to pay for.
5. **The upgrade path is deliberate.** Any path needing a stronger level
   changes this map in the same commit as the mechanism: the map is the
   review surface, not a description archaeologists reconstruct.

## Audit cross-check (RESEARCH_LOOP cycle 9, 2026-10-20)

All 13 paths cross-checked against the cycle 9 correspondence-audit
findings. Results:

- **Verified**: stock, payment transition, refund cap (post-`3c10bd2`
  three-layer), loyalty, webhook receipts, checkout idempotency (four
  Reservation states), invoice delivery, FX freshness (structural
  `FxQuote`), store credit. Each path's enforcement point matches its
  labelled mechanism.
- **Gap closed (cycle 10 iteration 2)**: the JobQueue's dead-letter
  path was found missing from this map by the cycle 9 audit. It is
  a background-worker consistency path (at-least-once dispatch with
  a `MAX_RETRIES` ceiling and a dead-letter queue), not a
  transaction-path consistency level. Now on the map as the
  "Background job dispatch" row, with `Omni.JobQueue` as its spec
  reference.
- **No drift found**: every labelled mechanism matches its enforcement
  point in the current code. The map is accurate as of this audit.
