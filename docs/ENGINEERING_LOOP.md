# Engineering Loop: method & ledger

A continuous cycle now that the core platform is feature-complete. Each
cycle runs the same five phases; nothing enters implementation without a
research note or a verified user/vendor signal.

## The loop

1. **ANALYZE**: current gaps + competitive scan + **RESEARCH STEP**:
   pull papers, protocol specs, and release-notes from the field
   (agentic commerce, retrieval, Postgres, distributed systems) and
   extract what is applicable to a self-hosted Rust commerce kernel.
2. **ROADMAP**: rank candidates by (user value × dogfood value) / risk.
   Declare scope for the cycle in this file.
3. **IMPLEMENT**: build behind the existing gate discipline.
4. **TEST/VERIFY**: `./scripts/gate.sh`. No exceptions, no substitutes.
5. **RECORD**: append the cycle result to the ledger below, name the
   next cycle, repeat.

## The gate is the loop (`scripts/gate.sh`)

One command, and it is the only acceptable way to verify a cycle:

```
./scripts/gate.sh              # everything, provisions its own scratch PG
./scripts/gate.sh --fast       # skip the live-DB chain tests
./scripts/gate.sh --from clippy   # resume
./scripts/gate.sh --list          # phases
```

It exists because a hand-run gate failed three separate ways, and every one
of those failures produced a **confident wrong answer**:

| Failure | What it looked like | What the script now does |
|---|---|---|
| Tree mutated mid-build | 812/812 green, when the tree had 33 tests' worth of code removed. Only the *count* gave it away. | Fingerprints the tree before and after. If it moved, the verdict is **INVALID** (exit 2), never "pass". A green suite that did not measure this tree is not evidence about this tree. |
| Test inventory drifted | `AGENTS.md` claimed `ecom-core` had 227 tests; it had 209. Nobody noticed for months. | The `inventory` phase measures every crate and **fails the gate** if the document disagrees. The inventory can no longer drift. |
| clippy blind to examples/tests | Two real warnings in `paypal.rs` and `rate_limit.rs` survived review, because the canonical CI command omits `--all-targets`. | Runs `--all-targets`. |

Exit codes: `0` pass · `1` fail · `2` **invalid/unverified** · `3` usage.

Every phase is verified to actually *fail when it should*. An early version of
the inventory parser read a table it could not parse, printed nothing, and
exited 0: so the phase reported success while having checked nothing. It now
exits non-zero and fails the gate on any parse error, and the table is parsed
structurally (so a crate in a combined `1 / 1` cell is read correctly instead
of being reported as missing). Verified by deliberately corrupting a number:
the gate fails with `ecom-db: AGENTS.md says 999, actually 71`.

It also writes `docs/loop-state.json` (HEAD, fingerprint, validity, per-phase
failures, measured counts) so the loop's own state is inspectable data rather
than prose in this file.

**Phase timing matters as much as correctness.** The first working version of
the `inventory` phase looped `cargo nextest list -p <crate>` once per crate,
which costs a test-binary rebuild each time: **ten-plus minutes**, versus
twenty seconds for a single workspace listing with per-crate counting in
`awk`. A gate nobody waits for is a gate nobody runs, so the phase was rewritten
even though it was already correct. This is the same lesson as the target-dir
default, learned twice.

**Two rules that follow from it:**

- **Never edit files while a gate run is in flight.** That is what produced
  the 812/845 episode. The script detects it; the fix is not to do it.
- **A gate too slow to run is a gate nobody runs.** The script shares the
  repo's target dir by default rather than isolating itself; `GATE_TARGET_DIR=`
  opts into isolation when CI wants it. A cold rebuild of this dependency tree
  costs tens of minutes, and speed is what keeps the discipline alive.

## Running a cycle

A cycle is only finished when all five phases happened. Concretely:

1. **Research first, and record the finding even when it says "don't".**
   Three of the first four cycles changed scope because of it. A research
   step whose output is "no" is a successful step.
2. **Declare scope in this file before writing code**, including what is
   explicitly out of scope and why. Cycles 2 and 3 both narrowed scope this
   way, and both narrowings are now the most useful part of their entries.
3. **Implement behind the hexagonal rule**: ports in `ecom-http/src/ports.rs`,
   adapters in `adapters.rs`, no `Repo::new()` in route handlers.
4. **Run `./scripts/gate.sh`.** Not fmt-then-clippy-then-nextest by hand 
   the hand-run version is what produced three wrong answers this cycle.
5. **Record the result and name the next cycle.** If a test was written to
   cover a bug, say whether it actually *reproduces* that bug. One did not,
   and saying so is worth more than the test.

## Dogfood rule

Any new capability ships as a crate the rest of the estate can consume
(published or workspace-exact-pinned). New repos are created when a
capability deserves standalone life. The estate composes or it doesn't
ship.

## Research sources (rotating)

- Model Context Protocol spec + Rust SDK (`rmcp`)
- Agentic Commerce Protocol (Stripe/OpenAI, 2025+): checkouts inside
  agent conversations
- Retrieval: BM25/dense hybrid + reciprocal rank fusion (RRF), pgvector
  & ParadeDB `pg_search` release notes
- PostgreSQL major-version release notes (18: async I/O, skip scan)
- QuestHive + estate repos (internal dogfood signals)

## Cycle 1: scope (declared 2026-10-05)

**Theme:** agentic commerce surface (`ecom-mcp` crate).

**Research findings driving it**

- `rmcp` 3.5.0 (2026-09-28) is the official SDK, on spec `2026-07-28`,
  releasing weekly: treat it as a fast-moving dependency: exact-pin it.
- CVE-2026-63128 affects rmcp's *stateful Streamable HTTP* server, fixed in
  2.0.0 → floor is 2.0.0; stdio/Streamable-HTTP stateless only until the
  advisory is re-verified against our version.
- ACP (`agenticcommerce.dev`, Apache-2.0, spec 2026-04-17, Stripe+OpenAI)
  is **MCP-native by design**: it binds checkout to MCP tool discovery.
  That is the wedge: no peer ships an owned MCP surface in a self-hosted
  Rust commerce kernel.
- ACP splits cleanly into a *read* half (product feed/discovery) and a
  *write* half (delegated payment tokens, checkout session). Cycle 1 ships
  the read half only: it is safe to expose, needs no payment authority,
  and is what agent discovery actually requires to start.

**In scope**

1. `crates/ecom-mcp`: new workspace crate. Narrow, brand-agnostic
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

## Cycle 1: result

Shipped `crates/ecom-mcp` (52 tests) + the `ecom-http` adapter (6 tests).
Design and usage: `docs/AGENTIC_COMMERCE.md`.

Gates: fmt clean, workspace clippy clean, `ecom-mcp` 52/52, `ecom-http`
`agent_catalog` 6/6, full workspace suite: see ledger below.

**The finding worth carrying forward:** the protocol round-trip test
(`tests/protocol.rs`) caught a fault that 39 passing unit tests could not. With
`#[tool_handler]` missing, the server advertised the tools capability, every
tool function worked when called directly, and an `rmcp` client over a duplex
got an empty `tools/list` and `METHOD_NOT_FOUND` on every call. **A seam that
is only ever tested from one side is not tested.** Any future transport-level
surface gets a real-client suite in its first cycle, not after an incident.

## Cycle 2: analysis (2026-10-05)

**Declared theme was** "serve the agent surface over HTTP, with auth." The
analysis changed it. Two things happened.

### 1. A real bug, found by running the chain tests

`brand_chain` began failing with *"advisory lock held by another instance"* 
on the third call in a single process.

`run_brand_migrations` took `pg_try_advisory_lock` through a `PgPool` and
released it through the same `PgPool`. **That lock is session-scoped:** it
belongs to a backend, and only that backend can release it. Nothing in that
code guaranteed the unlock landed on the connection that took the lock. When
it didn't, the lock stayed held on a pooled backend: and since then *every*
call fails, on every boot, until the process exits. A brand binary would have
refused to start, forever, with a message blaming "another instance."

This is the shape of bug that only shows up when you actually run the thing.
It survived because `brand_chain` had been passing, and because the failure
mode is timing-dependent.

**Fix:** pin one acquired connection for the lock's entire lifetime and do all
the work on it. Connection drop is the backstop if the function ever unwinds.

**Honest note on the test.** The regression test asserts the post-condition
(no backend holds the lock key; repeat calls succeed) and passes on the fixed
code. It does **not** deterministically reproduce the original failure: sqlx
usually hands back the same idle connection, so the bug only manifested under
particular pool timing. `brand_chain` remains the load-bearing guard. A test
that passes against the bug is worse than no test, so this says so in its own
doc comment rather than claiming coverage it doesn't have.

### 2. ACP's delegated-payment spec reframed "auth" as "allowance"

The Delegated Payment Spec (`developers.openai.com/commerce/specs/payment`)
is not about token auth. Its core object is an **allowance**:

```
allowance: {
  reason: "one_time",
  max_amount: <int>,
  currency: <ISO-4217>,
  checkout_session_id: <str>,
  merchant_id: <str>,
  expires_at: <RFC 3339>
}
```

plus **risk signals**: `{type: "card_testing", score: N, action:
"blocked" | "manual_review" | "authorized"}`.

Read against this engine, that is a concrete gap, not an abstraction:

| ACP concept | Engine today | Verdict |
|---|---|---|
| `max_amount` cap on a payment credential | nothing | **gap** |
| `one_time` (single-use) | nothing | **gap** |
| `expires_at` on a credential | `api_keys.expires_at` exists | reusable |
| risk signal `type`/`score`/`action` | `fraud_engine` emits `risk_score` + `risk_level` + `triggered_rules` | **close but not mappable 1:1** |
| agent identity | `ApiKeyAuth` extractor + `Scope` (`products:read`) already works, keys SHA-256 hashed | **already sufficient for read** |

The fraud engine's `<30 / 30-59 / ≥60` bands and `TriggeredRule { rule,
description, points }` do not decompose into ACP's
`{type, score, action}`. Mapping them would mean inventing a translation that
loses information: precisely the kind of seam that should not be built
speculatively, six months before the write half is allowed to exist.

### Cycle 2: revised scope

**Ship:** an ACP-shaped *allowance* value type in `ecom-core`, fully
specified and tested, with no payment wiring yet. It is the vocabulary Cycle 3
needs, and it is the one ACP concept the engine cannot currently express at
all. Cheap now (a pure value type), expensive later (retrofitting a money cap
onto a live payment path).

**Explicitly deferred:** HTTP mount of the MCP surface, cart tools, delegated
payment, and any ACP↔fraud-engine translation. Each needs its own cycle, and
the fraud mapping needs a decision about which is authoritative: ours or
ACP's: which is a design question, not a coding one.

**Why read-only still holds:** an allowance type is not a capability. Nothing
can spend it until Cycle 3 wires it to a PSP token, and that is the gate.

## Cycle 2: result

**Shipped:** `ecom_core::allowance` (18 tests) + a real bug fix in
`run_brand_migrations` + a workspace clippy sweep to genuinely zero warnings
(including two pre-existing `paypal.rs` / `rate_limit.rs` findings the
canonical gate never surfaced because it doesn't build examples).

Also worth recording: the ACP↔fraud mapping was **not** built, on purpose.
`fraud_engine`'s bands and `triggered_rules` do not decompose into ACP's
`{type, score, action}` without losing information, and picking which side is
authoritative is a design decision, not a coding one. Building a lossy
translator speculatively would have been the wrong kind of fast.

## Cycle 3: analysis (2026-10-05)

**Declared theme was** "hybrid retrieval + reranking." The research and a read
of the actual schema redirect it.

### RRF is the right mechanism: but there is nothing to fuse yet

The retrieval literature is unambiguous and unusually clean here. Reciprocal
Rank Fusion (Cormack et al., 2009) sums `1/(k + rank)` across result lists and
never looks at a raw score. That is precisely the property needed to combine
BM25 (unbounded, corpus-dependent) with cosine similarity (`[-1,1]`): the two
distributions cannot be normalized into agreement, and attempts to do so are
why naive weighted fusion fails in production. Reported e-commerce numbers:
0.7497 NDCG@10 hybrid vs 0.6983 BM25 vs 0.6953 dense on WANDS.

The problem is the engine has only **one** ranked list to fuse:

| Path | Status |
|---|---|
| `tsvector` full-text (`create_search.sql`, `add_full_text_search.sql`) | ✅ live, weighted A/B/C |
| trigram similarity (`search_suggest`, `search_fulltext`) | ✅ live |
| pgvector / dense embeddings | ✅ **already live**: `products.embedding vector(384)` + ivfflat cosine index, migration `1790000137` **and** its boot-patch twin, plus `services/semantic_search.rs` and `GET /api/v1/search/dishes` |

> **Correction (2026-10-10).** This analysis originally concluded that no
> `vector` column existed anywhere, on the strength of a grep for `vector(` 
> which matches `tsvector` and so missed the pgvector column entirely. Both
> retrievers have existed for a while. The mistake was trusting one narrow
> grep for a claim this consequential; the engine's own `lib.rs:1298` boot
> patch said `ADD COLUMN IF NOT EXISTS embedding vector(384)` in plain sight.
>
> The conclusion drawn from the bad evidence happened to be *conservative*
> (ship the pure algorithm, wire nothing), which is why the error was harmless
> in effect. The same error run in the other direction: "the vectors exist, so
> fusion is a small change": would have been expensive.
>
> **Lesson for the loop's research step: a negative result ("X does not
> exist") is a much stronger claim than a positive one, and needs a positive
> search for its absence, not a single pattern that could silently miss.**

### What this says about Cycle 3

The dependency is the **embedding backfill**, not the fusion algorithm:

1. migration adding `embedding vector(N)` + HNSW index: which means a **new
   boot-patch twin** (both schema paths must converge; `fresh_chain` enforces
   it).
2. a backfill job over the existing catalog, using the `all-minilm` Ollama
   sidecar already running on the box.
3. *then* RRF, which is ~20 lines of pure function once two lists exist.

This is a deployment-shape change (a required extension with real data), not a
crate addition: so it needs an argument, not a benchmark win on synthetic
queries. That is exactly the discipline the loop is for: the cheap thing to
write (RRF) is the last thing worth writing.

Cross-encoder reranking is deliberately **declined** for now: high precision,
high cost, and wrong for single-node self-hosting. Recorded as a decision, not
an oversight.

`mv_product_co_purchases` (co-purchase data) and the trigram suggest path stay
untouched this cycle.

### Cycle 3: scope

**Ship the pure part, refuse the speculative part:** an RRF implementation in
`ecom-core` with an exhaustive test suite: but **no** fused query path until
the backfill has populated vectors, because the semantic query filters
`WHERE embedding IS NOT NULL` and returns nothing on an un-embedded catalog.
RRF over an absent dense list must provably degrade to keyword order, and that
degradation is the test that matters.

*(Written before the correction above: the premise "no vectors exist" was
wrong, but the conclusion "don't wire fusion until vectors are populated" was
still right: for a different reason, namely `embedding IS NOT NULL`.)*

## Cycle 3: result

**Shipped:** `ecom_core::rrf`: 15 tests, and **no caller**, deliberately.

The algorithm is small and now exhaustively specified: `1/(k+rank)` summed
across lists, k clamped non-zero, rank 0 clamped at the boundary (a SQL
`row_number()` returning 0 must not divide by zero), output broken by id so
identical input always yields identical order: HashMap iteration order would
otherwise make results non-reproducible between runs and poison any cache or
A/B comparison built on them.

The tests that matter most are the degradation ones, because they describe what
production will actually do until the dense half exists: a single list passes
through **unchanged**, an empty second list does not reorder the first, and all
empty lists fuse to nothing. Also pinned: fusion never drops or invents a
document (the output is the union of inputs), and agreement between two
retrievers beats any single-retriever rank.

The embedding migration, boot-patch twin and semantic route already existed;
what was deliberately **not** built was the *fused query path*: a deployment-
visible behaviour change that deserves its own cycle, behind a kill switch,
rather than being bundled into an algorithm commit.

**Verification:** fmt clean; workspace clippy `-D warnings` clean at **zero**,
including examples: this surfaced two pre-existing findings in `paypal.rs`
(an `if let`/`else` that should be `map_or_else`) and `rate_limit.rs` (an
irrefutable `if let` that would have broken under `redis-rate-limit`), which
the canonical gate never showed because it does not build examples;
**845/845** lib tests, `fresh_chain` + `brand_chain` live.

**A caution worth carrying into every cycle:** one run in this cycle reported
812/812 green while the working tree was momentarily mid-revert, which
silently dropped 33 tests from the binary. The count was the tell: 812
instead of 845. A green run is only evidence if the tree matches what was
measured. Check the number, not just the colour, and never mutate the tree
while a gate run is in flight.

## Cycle 4: analysis (2026-10-10)

**Declared theme was** "embedding storage + backfill, so RRF has a second list
to fuse." Every precondition in that scope turned out to **already exist**:

| Declared precondition | Reality |
|---|---|
| `embedding vector(N)` migration + boot-patch twin | ✅ `1790000137_product_embeddings.sql` + `ecom-db/src/lib.rs:1298`, `vector(384)`, ivfflat cosine index |
| Dimension measured, not assumed | ✅ already pinned: 384 = `all-MiniLM-L6-v2`, and `services/semantic_search.rs` documents the sidecar contract (`EMBEDDINGS_URL`, `EMBEDDINGS_MODEL`) |
| Backfill path | ⚠️ partial: per-product embedding exists on the admin route; **no bulk resumable backfill worker** |
| Fused query path | ❌ the one genuinely missing piece |

`GET /api/v1/search/dishes` ran semantic **or** trigram, never both: a race
with a preference order, not hybrid retrieval. If the vector list returned any
row it won outright; the keyword answer was discarded even when the sidecar
was barely working, and an exact SKU query that the vector index ranks poorly
had no way to win.

So Cycle 4 became: **wire the fusion**, using the RRF built in Cycle 3.

### Honest accounting of the Cycle 3 error

Cycle 3's analysis table said *"no `vector` column exists in any migration."*
That was false, and the cause was method, not bad luck: the grep pattern
`vector(` also matches `tsvector`, which is everywhere in this codebase, so
the pgvector column was invisible to it. Both retrievers existed the whole
time. The `vector(384)` boot patch was sitting in `ecom-db/src/lib.rs:1298`.

The saving grace was that the wrong evidence produced a *conservative*
decision: build the pure algorithm, wire nothing. Run the same mistake the
other way ("vectors exist, so fusion is a small change") and it would have
been expensive.

**Standing rule for the research step: a negative result ("X does not exist")
is a much stronger claim than a positive one, and demands a positive search
for its absence.** One narrow pattern is not a search.

## Cycle 4: result

**Shipped:** `services/fused_search.rs` (19 tests) and the fused
`GET /api/v1/search/dishes` route. RRF has its first caller.

- **Both retrievers, always attempted.** Keyword unconditionally (it has no
  external dependency); semantic best-effort, where a down sidecar or a failed
  query is an empty list rather than an error: search must survive the
  embeddings being unavailable, which is the entire reason the contract is
  "degrade to the other list".
- **`CANDIDATE_DEPTH` = 30, deeper than the 12-row page**, because fusion
  reorders: a document ranked 15th by *both* retrievers beats one ranked 1st
  by either alone, and that is only observable if the 15th was fetched.
- **Kill switch** (`SEARCH_FUSION`) reproduces the pre-fusion answer exactly
  via an explicit `fuse_legacy`, so "off" is a readable decision rather than a
  branch buried in the fusion logic.
- **Response labels are a contract**: `trigram` and `semantic` keep their
  existing meaning for current clients, `fused` is the only new value. A test
  pins the label strings.
- **Zero-limit is zero rows.** `rrf::take(0)` means "everything": the right
  default for a display helper, wrong for a search page. Handled explicitly
  rather than inherited.
- `Candidates` and the semantic query live behind the service, so the route
  decides *that* fusion happens, not *how* a list is produced. The now-dead
  inline `DishRow` alias and the hand-built vector literal left the route with
  it.

**Cycle 4 not done (named for Cycle 5):** there is still no bulk, idempotent,
resumable backfill worker: only per-product embedding on the admin route. On
an un-embedded catalog the fused route degrades to keyword, correctly, but the
semantic half contributes nothing until products are embedded.

## Cycle ledger

| Cycle | Theme | Research input | Outcome |
|---|---|---|---|
| 1 | Agentic commerce: `ecom-mcp` crate | MCP spec 2026-07-28, rmcp 3.5.0, ACP 2026-04-17 | ✅ 52 tests, fmt/clippy clean |
| 2 | Advisory-lock bug + ACP allowance vocabulary | ACP Delegated Payment Spec | ✅ bug fixed, 18 tests |
| 3 | Reciprocal Rank Fusion, no caller yet | Cormack et al. 2009; WANDS NDCG | ✅ 15 tests |
| 4 | Wire fusion into the live search route | Re-analysis: both retrievers already existed | ✅ 19 tests, RRF's first caller |
| 5 | Bulk embedding backfill worker | idempotent/resumable job patterns | pending |


## Cycle: payment lifecycle: spec, then implementation (2026-10-13/14)

The full loop arc in one domain:

1. **Lean spec** (`ecom-engine-spec`, Omni.Payment): the transition function
   as a total, fail-closed match: every illegal transition `None`.
2. **Rust port** (`ecom-core::payment_lifecycle`): `step`, `is_terminal`,
   `carries_money_effects` + the reachability test enumerating every
   (state, event) pair.
3. **Live wiring** (`ecom-worker` poller): the computed status validated
   against `step(current, event)` before the write; stale pollers refused
   with a warn.
4. **The model correction the wiring forced**: Pending + Confirm ->
   Completed is legal: the crypto flow has no separate submission step.
   The spec's Confirm-from-Confirming-only was too strict; the DB guard
   (`WHERE status IN (pending, confirming)`) proved the real flow.
5. **The process catch**: the poller commit shipped without the lifecycle
   changes it compiles against (HEAD broken); caught by worktree-verify,
   fixed in the next commit, root cause recorded.

## Cycle: refund ledger + fuse_n (2026-10-13)

- `ecom-core::RefundLedger` (15 tests): conservation under partial refunds,
  the penny-after-full-refund refused: ported from Omni.Refund.
- `fuse_n` (9 tests): the N-list fusion generalization in fused_search.rs 
  the route stays on the proven two-list fuse() until a third retriever
  lands.
- `ecom-core::rrf`: accumulation monotonicity + strict accumulation over N
  lists (Omni.RrfN's Rust counterparts).

## Coordination protocol (two agents, one tree)

Proven this cycle: the parallel session's Money<C> refactor breaks
`cargo build` for the whole tree while in flight. The protocol:
- each agent verifies HEAD in an isolated `git worktree` (build + tests),
- treats the shared tree as the other's during their turn,
- commits only its own staged files (never `git add -A`).


## Cycle: refund machine + the gate catching a broken merge (2026-10-15)

**Iteration 16: refund processor machine (Rust + Lean, both committed).**
`ecom-core::refund` gains RefundStatus/RefundEvent/refund_step (Stripe's
five-state lifecycle as a total, fail-closed match) and `release`: the
exact inverse of RefundLedger::refund, because a refund can be
ledger-committed and processor-FAILED, and without release one failed
processor refund permanently strands the customer's money.
refund_release_roundtrip: the round-trip theorem. The Lean spec
(Omni.Refund second half) mirrors it: six-edge count, terminal
classification, pending-only-from-requires_action, release theorems,
round-trip for every input. Proof lessons: omega and rw both cannot see
through anonymous-constructor projections: reduce with `show` first;
ascribe `have` in the exact syntactic form the rewrite needs.

**Process catch #1: untested API shipped.** 6ffdf39 shipped the machine
with no tests of its own (the commit message's "17/17" was all ledger
tests). d4ba365 pinned it: six edges individually, terminal refusal
sweep, the 20-pair enumeration count, release semantics, and the
round-trip property over boundary ledgers.

**Process catch #2: the gate's own output poisoned its fingerprint.**
loop-state.json was tracked; every run that wrote a different state
invalidated the NEXT run's baseline (chicken-and-egg: the file can only
be committed after a valid run, and the differing file made every run
invalid). Untracked it; the gate's output can never again be the reason
a run is INVALID.

**The big one: a duplicate migration version silently aborted every
fresh chain.** The Forgejo merge landed two migrations both claiming
1790000138. sqlx applies the first, tries the second, the
_sqlx_migrations insert hits the version PK, the chain aborts: and
run_migrations tolerates all migration errors, so fresh databases came
up missing EVERYTHING after 138 (consent_events, door_label, FSMS,
gift fields) with no error anywhere. brand_chain passed; fresh_chain
caught it, exactly its job. Repair (096df67): renumber the gift file to
1790000243, boot-patch twins for what long-lived databases can't reach,
manifest extended, and examples/migrate_dump.rs so "the chain silently
stops at N" is diagnosable in one command. Lesson: run_migrations'
fail-open tolerance makes the MIGRATION LIST ITSELF a thing to verify 
migrate_dump is now the first diagnostic for any chain weirdness.

**Gate verdict: PASS**: 952 lib tests, clippy clean, inventory matches
(16 crates), both chains converge on a fresh scratch pgvector.


## Iteration 17: the sweep's claim gets a model edge (2026-10-17)

Reading the late-payment sweep against the lifecycle found the model
describing an event nobody performs: SelfHeal claimed expired ->
completed in one step, but the sweep physically does two writes: the
atomic claim (WHERE status = 'expired' SET confirming) then the gated
confirm. Model fiction replaced by the real shape: Event::Recover
(expired -> confirming), the claim's WHERE clause is the gate, and the
completion stays the ordinary Confirm. Bonus: every edge into Completed
is now a Confirm edge, so the reachability theorem got STRONGER 
the sweep shortcut disjunct is gone from both the Rust test and
Omni.Payment's completed_reachable_only_by.

And the sharper finding: the spec had DRIFTED: it never received the
iteration-13 corrections (pending + confirm -> completed, confirming +
startConfirm idempotent). The wiring taught the Rust model twice before
the Lean model caught up. Loop rule reinforced: a model correction
ships to BOTH repos in the same session, not "eventually".

All theorems hold under the corrected model: echo confinement,
idempotent delivery, never-backward, refunded terminality unchanged.
make ci green; 243/243 core, 139/139 worker; clippy clean.


## Iteration 18: the embedding backfill worker (2026-10-17)

Row 5 of the queue ("bulk embedding backfill worker"): closed. The
fused-search work proved the RRF arithmetic and wired the route, and the
semantic leg retrieved from an EMPTY column: `products.embedding` existed
(migration 1790000137 + boot-patch twin) and nothing populated it except
`POST /admin/search/backfill`, a repeat-until-0 admin endpoint. The field's
own framing of the failure ("search still returns results, they're just
wrong") is why this was worth a worker rather than more docs.

Design grounded in production playbooks rather than invented: pg-raggraph's
resumable NULL-predicate backfill, the freehire embedder's one-batch-per-wave
write, pgvector's refusal of wrong-width vectors.

- `ecom-core::embedding` (pure, 8 tests): what text a product is, the 384
  dimension that matches the column, validate-before-write with a NAMED
  error (pgvector's own error arrives after the round trip and names only
  arity), pgvector literal formatting, and the sidecar defaults so three
  call sites cannot spell them three ways.
- `ecom-worker::embedding_backfill` (11 tests): resumable by construction
  (the predicate IS `embedding IS NULL`), one sidecar call + one
  `UPDATE ... FROM unnest()` per wave, `WHERE embedding IS NULL` so a
  concurrent run cannot double-write, poison rows isolated to themselves,
  the remaining count logged every cycle (the monitoring story IS the log
  line), column-existence guard for deployments without the column.
- `ecom-http`: the admin endpoint delegates to the same client and the same
  `split_wave`, deleting a per-row loop that broke on the first embed
  hiccup and wrote vectors without validating their width; and the
  duplicated text builder is gone: the query path and the catalog path
  describe products identically by construction.

Lesson (boring, expensive to learn twice): the first draft of the drain
predicate contradicted its own test: `max_rows_per_cycle == 0`
(unlimited) returned false on a full batch. The test caught it because the
predicate was pure. Pure logic in workers is not a style preference; it is
the only part of a worker testable without a database.


## Iteration 19: the refund double-spend (2026-10-17)

The over-refund invariant was **check-then-act** in both customer refund
paths: read the committed refund sum, compare against `order.total`,
INSERT. Two concurrent requests read the same total, both passed, both
inserted: refunds on one order could exceed what was captured, and
neither the comparison nor the repo's bare INSERT could say no. The typed
ledger from iteration 13 sat unused while the engine relied on that
read-then-write.

Two authorities now, doing different jobs:

1. **The typed gate** (`ecom_core::refund::admit`): the decision and the
   customer-facing message. `to_minor_units` is fail-closed: negative
   amounts, sub-minor-unit precision, and out-of-range values are refused,
   not coerced: and a corrupt history (already refunded > captured)
   refuses new requests instead of advertising a negative balance, logged
   as an incident. `admissible_amount` in the route is pure, so the
   message a customer sees is a tested decision.
2. **The transaction** (`RefundRepo::create_capped` /
   `request_refund_capped`): a per-order `pg_advisory_xact_lock` serializes
   admission, and the sum is re-checked inside the lock, so under READ
   COMMITTED the loser sees the winner's committed row and is refused. The
   isolation-level caveat is documented in code: under REPEATABLE READ this
   needs a serialization retry, not this lock.

The cap lives in the PORT signature, so no caller can skip it.

**Tested where it matters**: four LIVE tests (`crates/ecom-db/tests/
refund_caps.rs`) drive the actual race with two connections: concurrent
60%-of-captured refunds admit exactly one; sequential partials both land;
the penny after a full refund is refused; a rejected refund frees the
balance. Wired into the gate's chain-tests phase: a money-safety invariant
belongs in the authority, not only in a file. GATE PASS (992 lib tests,
clippy clean, inventory matches, refund_caps green).

## Two operational findings from certifying it

- **The gate can certify itself INVALID.** Two consecutive main-tree runs
  had all twelve phases green and still refused the verdict, because the
  parallel session kept editing while the gate measured. The worktree
  protocol exists for exactly this: an isolated tree at merged HEAD, cold
  build, `GATE PASS` with a stable fingerprint. The fingerprint guard is
  right to refuse a moving tree; the worktree is the answer.
- **`/tmp` is a 16G tmpfs**: a cold workspace build (40G+) cannot fit,
  and the resulting "No space left on device" cascades into four phases
  "failing" for no code reason. Isolated gate targets must live on disk.
  Related: `target/debug/incremental` had grown to **154G** of regenerable
  cache; purging it reclaimed that (and removed a real disk-pressure risk
  for the host).


## Iteration 20: REQ-E-052 closed: the block was a belief, not a property (2026-10-17)

The last open requirement, open since iteration 12: rate monotonicity was
deferred because divisibility monotonicity was believed to live only in
Batteries/Mathlib. It was never missing: core Lean ships
`Nat.div_mul_le_self` and `Nat.le_div_iff_mul_le`, and the "master lemma"
is the two of them plus `Nat.le_trans`:

    div_monotone k x y (h : x <= y) : x / k <= y / k

Two theorems fall out: `split_monotone_in_rate` (the platform share is
monotone in the rate: monotonicity through two order-preserving maps, the
formal content of "rounding cannot invert a comparison") and
`vendor_never_rises_with_rate` (the residual never rises: the two shares
cannot both rise). The engine's MidpointAwayFromZero policy gets its own
Rust mirror test, since the engine's rounding deliberately diverges from
the spec's floor (recorded, not silently resolved): a monotonicity
theorem about a policy nobody runs would be decoration.

**The lesson is the expensive kind**: the block was a belief about the
library, not a property of it. One greppable check ("does core ship
`le_div_iff_mul_le`?") closes what six iterations of honest deferral
recorded. When a requirement is deferred on a claimed missing capability,
the deferral entry should name the exact check that would un-defer it 
this one now does retroactively.


## Iteration 21: the staleness loop closes (2026-10-17)

Iteration 18's honest-scope remainder, shipped: product text changes now
drop the embedding (one CASE in ProductRepo::update), so the backfill
worker's resumable NULL-predicate cycle re-embeds exactly what changed.
The mechanics that make it precise: SET expressions see the pre-update
row, so `name IS DISTINCT FROM COALESCE($2, name)` compares old against
incoming; IS DISTINCT FROM carries NULLs for partial updates; a same-text
update keeps its vector; non-text edits never touch it. Four live tests
pin both directions, wired into the gate's chain-tests phase.

The design property worth naming: staleness detection lives IN the write
path, not in a sweep comparing timestamps. No embedding_created_at column,
no nightly diff, no CDC: the update that invalidates is the same UPDATE
that changes the text, so the window for a stale vector is exactly zero
statements wide. Derived-data freshness, achieved by construction rather
than by monitoring (the pg_trickle thesis, at this system's scale).


## Iteration 22: the estate, verified live (2026-10-17)

The engine loop's "verify" step walked off the engine and onto the
estate: homebite_mono's launch E2E drives the full marketplace lifecycle
against the LIVE deployment (fresh e2e-* entities, Stripe test mode), and
had been stuck at "an active variant exists".

Diagnosis against production, read-only: the first vendor product in
admin-listing order was sold out: stock 0 on its only variant. Not an
engine regression; the suite was a stock-level oracle, halting on one
product's inventory instead of testing the lifecycle. Second finding on
the way: the scan's next winner carried a REQUIRED modifier group, and
the plain locker-order payload doesn't select extras: the engine's
required-group gate refused it, correctly. The picker now prefers a dish
that is both in stock and plain (one batched variant call, one public
listing per vendor), and reports what it excluded.

Result: 43/44 steps green live: locker order, door codes, rider CAS
dispatch, subscriptions, purchase orders, blog. The 44th is the Stripe
test-mode probe, which needs STRIPE_SECRET_KEY exported (the documented
user-side pending item); it now reports skipped-with-reason instead of
masking a lifecycle failure. The engine behaviors this loop built or
verified: lifecycle gates, CAS claims, the dispatch state machine: all
passed against production on the first run.


## Release contract for the next tag (2026-10-17)

Tag audit against v1.99.0 (current tip of the tag scheme):

- **Already tagged** (in v1.99.0): the embedding backfill worker (2ee1289),
  the refund double-spend fix + its gate phase (3c10bd2), the refund test
  pinning, the REQ-E-052 Rust mirror (76c6808). Brands pinning v1.99.0 get
  the money-safety and backfill work.
- **Awaiting the next tag**: the embedding staleness rule (effe1bf) + its
  four live tests + the gate's embedding_staleness phase, and the
  reconciled inventory. Search-freshness work, not money-safety.

**Upgrade contract for brand repos** (homebite pins v1.86.1: far behind;
kp-main is current to within docs):

1. Bumping past the staleness fix REQUIRES spawning
   `EmbeddingBackfillWorker` in the composition root: otherwise text
   changes NULL vectors that nothing re-embeds, a search regression by
   deployment config. The worker is additive; forgetting it degrades
   search instead of breaking the build, which is exactly the kind of
   silent failure the loop exists to prevent. Spawn it or accept manual
   `POST /admin/search/backfill` runs.
2. `RefundPort::create_capped`/`request_refund_capped` are port-signature
   changes: any brand-side mock or implementation breaks at compile time.
   This is deliberate: a money-safety change should be impossible to
   merge unaware.

The next tag number is the release owner's call (v1.99 is taken; the
scheme's next step is a versioning-policy question, not a loop one).


## Iteration 23: the fraud bands join the spec (2026-10-17)

The fraud engine (ecom-http::services::fraud_engine) gated real orders on
an inline if-else nobody could test in isolation. Omni.Fraud now pins the
decision machine: total, disjoint bands (29 low / 30 medium / 59 medium /
60 high), monotone in the score (more evidence never de-escalates), and
the action gate matching the classification. The RULES stay unmodeled on
purpose: signal weights are policy, the classification is invariant.

Two spec-side lessons, both the same lesson in different clothes:

1. **Draft, then delete.** The auto-approve iff-theorem was drafted and
   then removed as FALSE: `band = .low` holds for any rank outside {1,2}
   (bandOrdOf = 7 takes the low branch too), so band=.low iff rank=0 is
   not a theorem. The honest content was two directional facts. A proof
   assistant does not reward attachment to a pretty statement.
2. **Define for the prover.** Defining the band ordinal arithmetically
   (`min (score / 30) 2`) instead of matching the enum turned every proof
   into `omega`: the if-reduction case-bashes that consumed an hour all
   came from a definition shaped for the reader, not for the prover. Both
   readings are legitimate; pick the prover's when the file's job is
   proof.

Rust mirror: `risk_level` extracted as the single classification fn
(const), boundary quadruple + monotone sweep + auto-approve boundary
pinned. ecom-http 262 -> 265.


## Iteration 24: the enforcement audit: a machine is not a guarantee until every caller uses it (2026-10-17)

The premise looked like iteration-13 redux: order statuses were raw
strings, transitions sprawled. Wrong: a full lifecycle machine ALREADY
existed (ecom-core::order_status, 10 states, validated table, tested).
The actual finding was an ENFORCEMENT audit: exactly one call site (the
admin PATCH route) used it; four webhook paths wrote status UNGUARDED
through the repo's raw update. A machine with bypassed call sites is a
code-review artifact, not a guarantee.

- bacs_dd / paypal capture: late confirmations dragged orders BACKWARD
  to paid (the poller's own fixed bug, in two more rails)
- stripe charge.refunded: `let _ =`: refund onto any status, even one
  with nothing captured
- admin_fraud rejection: cancelled from an unvalidated state

Fix: OrderRepo::update_status_checked: current status under a row lock,
transition_to validation, WHERE-claimed write. In the port signature
(unskippable). Refused transitions become warn-logs plus skipped side
effects (Bacs invoice no longer sends on a refused paid-marking; PayPal
answers `skipped` with a reason instead of lying about success). The
unguarded raw update remains solely for the admin escape hatch, which
validates at the route layer by design.

Spec: Omni.OrderStatus pins the machine, and: the load-bearing part 
pins the three convenience predicates (canCancel/canRefund/isFinal) to
the table, so callers and writers can never drift. All four theorems are
decide/simp-checked over the finite table: the machine is small enough
that exhaustiveness is a fact, not a review.

Lesson: grep the CALLERS, not the module. `transition_to` existing made
the code look safe; the audit (who calls the raw path?) was the work.

Follow-up: live-DB test for update_status_checked's refusal path (the
refund_caps pattern), and the admin escape-hatch's raw path deserves an
aggregated warn-metric.


## Iteration 24, completed: the live follow-up lands (2026-10-17)

The queued follow-up from the enforcement audit: `order_lifecycle.rs`,
six live tests driving `update_status_checked` the way the webhooks do 
happy path lands, backward refused, terminal refuses all six successors,
duplicate paid-markings admit exactly one, divergent racers serialize
legally, missing order refused. Wired into the gate's chain-tests phase.

The test-craft catch: the first draft raced cancel-vs-paid and asserted
exactly-one: but `paid -> cancelled` is a legal TABLE edge, so both
racers legitimately landed. Mutual exclusion is a property of the
TARGET, not of the racers; same-target races are the ones that must
admit exactly one, and divergent races get the weaker (still real)
guarantee: every landed transition was legal at its own write time. The
live test caught its own spec being wrong: the cheapest place for that
to happen.


## Iteration 24b: the predicates become load-bearing (2026-10-17)

The audit's second finding: canCancel/canRefund/isFinal had ZERO engine
callers: the spec pinned them to the table, but the engine made live
decisions from drifted inline duplicates. Two found live:

- refunds route allowed processing-refunds the machine's can_refund
  refused: AND the table lacked the processing -> refunded EDGE. The
  route was the de-facto authority; resolved in its favor (kitchen time
  does not make captured money non-refundable). Table + predicate + Lean
  def all updated in the same commit, consistency theorem re-proving.
- admin cancel_order's inline `pending_payment || paid` was narrower
  than can_cancel (fraud rejection and pre-collection cancels are table
  edges). Adopted the machine: deliberate policy expansion, pinned.

Plus OrderStatus::parse: the string bridge the gates now use.

After this change the predicates are load-bearing: the spec's
consistency theorems pin them to the table, and the routes pin themselves
to the predicates. The three-way drift (table vs predicate vs route) is
structurally closed: and the consistency theorem caught its first real
drift within the module's first session, exactly its job.

## Iteration 25, completed: the kit dogfood wave (2026-11-01 to 11-04)

The breaker swap landed on main (699f605): 361 lines of in-tree atomics
state machine replaced by the estate's `breaker` =2.0.2, consecutive-
failure semantics preserved via `failure_rate_threshold(0.0)`, all 9
module tests including both wiremock integration tests passing verbatim
as the differential oracle. En route the gate caught three masked reds
on main (clippy 1.96 doc lint, inventory drift 1027 vs 1010, an
em-dash) and the chain phase caught a fourth: the advisory-lock test
double-applied on reused databases (brand_chain deletes ledger v1-3;
fixed 4e7d426, test-only hygiene).

The kit-alignment batch published four versions in one day:
typedids 0.1.0 (first release of the ID crate), cache-pal 0.5.0 (redis
0.27), otelkit 3.0.1 (sentry 0.37), api-paginate 0.2.0 (utoipa 5).
otelkit 3.0.1 shipped two real kit fixes its own tests forced: the
sentry feature had never initialized Sentry (guard permanently None),
and init() with no export path silently installed a record-nowhere
subscriber. Four blocker issues filed and closed; throttle-kit pending
on an agent-contested checkout, fetch-kit deferred to the reqwest 0.13
cycle.

Then the swap wave itself falsified two of its three candidates, which
is the loop working:

- **pagination: rejected on wire contract.** api-paginate serializes
  `items` and u64 total_pages via f64 ceil; the engine serializes
  `data` and uses integer saturating math specifically to avoid that
  precision loss. Swapping breaks every brand frontend's API contract.
  Dogfooding requires API-shape compatibility, not version alignment.
- **telemetry: rejected on architecture.** The engine's
  `build_otel_layer` is composable (returns a layer generic over the
  subscriber type; the binary owns composition). otelkit's public API
  is `init`/`from_env`: it installs its own global subscriber. Feature
  request filed upstream for a composable API; the engine's 116 lines
  stay until then.
- **cache: deferred.** 629 lines of Fred-backed cache is a backend
  migration design decision, not a swap.

Lesson: a dogfood candidate falsifies at the diff level in minutes:
field names, constructor signatures, layer-vs-installer. The alignment
batch's real product was not the swaps: it was four unblocked crates,
two kit bugs fixed by their own test suites, four closed issues, and
the evidence for which seams are real (ledger/accounting cluster,
typedids when the ID reconciliation is scheduled).

### Iteration 25 addendum: the rate_limit dogfood candidate falsified too (2026-11-06)

The third swap candidate (tower_governor + hand-rolled limiter ->
throttle-kit) dissolved at the dependency audit: tower_governor was a
vestigial dependency (declared, imported nowhere; removed), and the
"hand-rolled limiter" is a hardened sliding-window implementation whose
test suite encodes real incident lessons: XFF first-value spoofing
defeat, same-ms burst member-collision fixed by the atomic Lua script,
unbounded-map bounding by amortized sweep, Redis-unreachable degradation
to per-instance limits. throttle-kit adoption would change semantics
(GCRA vs sliding-window log) and add a redis-crate stack alongside
deadpool-redis/Fred, for near-zero gain. It stays available for a
future distributed-GCRA migration if rate-limiting requirements change.
Lesson (twice in one wave): audit the dependency tree and read the
module before believing a swap rationale.
