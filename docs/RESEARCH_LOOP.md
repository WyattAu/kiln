# Spec Research Loop — papers → solutions → spec → proofs

## Iteration 19 — 2026-10-17 — AXIS: hax trial (closes cycle 2 iteration 1)

**Setup (the blocker from the section above is resolved).** hax 0.4.2 has
prebuilt bundles — no opam needed. `cryspen/hax` release
`cargo-hax-v0.4.2` ships `cargo-hax-x86_64-unknown-linux-gnu.tar.zst`
(4.6 MB compressed, self-contained 19 MB binary, no toolchain pin
enforced at run time). `cargo hax tools install` then fetches **charon
`nightly-2026.09.02`** and **aeneas `build-183e4f0`** with checksum
verification. The Lean backend is `hax into lean` = charon → aeneas →
`.lean` proof project (emitted without Lean installed; building it needs
elan — still not installed, so this iteration audits *emitted code*, not
built proofs).

**Scope decision.** Translating all of `ecom-core` means compiling
sqlx + axum + tokio under charon; the compile kept losing to server
restarts and the machine was at load 21/16 cores. The audit question is
narrower than the crate: *how does the Lean backend encode `Money`?* So
the trial ran against a **faithful extraction** of the type
(`~/.local/state/hax/money-trial`, 6 tests green, no engine deps beyond
`rust_decimal` + `serde`) — the same reasoning cycle 1 used for
`selfHeal`. Extraction is not the crate; it is the subject.

### Result 1 — money: the audit's answer is a hard NO

`cargo hax into lean` on the extraction: **exit 1, 30 × "Arrow types are
not supported yet"**, and the emitted `proofs/lean/` is not a proof of
money at all:

| Rust | Emitted Lean |
|---|---|
| `trait Currency { const CODE }` | `structure Currency (Self : Type) where CODE : RustM Str` ✓ |
| `struct Gbp/Usd/Eur` | `def Gbp := Unit` (reducible) ✓ |
| `struct Amounted<C>(Decimal, PhantomData<fn() -> C>)` | **absent — no structure at all** ✗ |
| `checked_add` / `checked_sub` / `checked_mul` / `convert` | **`axiom Amounted.checked_add`** in `FunsExternal_Template.lean` ✗ |
| `is_positive` / `is_zero` / `percentage_of` / `to_pence` | not emitted ✗ |
| `.map(\|d\| …)` closures | `Unit`, one error each ✗ |

aeneas's design is explicit, and this is the finding: **any function
whose type mentions a foreign type is emitted as an `axiom` in a
template file the human is meant to fill in**, and the run fails.
`rust_decimal::Decimal` appears as `→ RustM` — a hole, not a model. So
the pipeline is *sound* (it never emits wrong code) but it verifies
**nothing** about money: the one thing we wanted audited is exactly
what gets stubbed.

A follow-up experiment tested the obvious escape (rewrite the three
`checked_*` bodies closure-free, since every arrow error was a
`.map(closure)`): arrow errors fell 30 → 27 but `checked_add` **stayed
an axiom**. The closure was a secondary loss; the driver is foreign-type
opacity.

**Verdict: reject hax for money.** Hand-written `Omni/Money.lean` (rational
+ `powTen` integer representation, chosen for build speed over Mathlib
`Rat`) remains the tool. Modelling `Decimal` by hand for aeneas to
consume would be the same spec written by hand, with more tooling and a
CI dependency on a charon/aeneas toolchain we don't otherwise need.

**Two behavioural findings from writing the extraction** (both are
candidates for the next spec iteration, neither is a bug report yet):

1. `Money::to_pence` **truncates** a fractional penny rather than
   refusing it — it delegates to `ToPrimitive::to_i64`, so
   `Money::from_decimal(4.995).to_pence() == Some(499)`. The doc comment
   promises `None` only when the value doesn't fit `i64`, which is true
   but narrower than a reader assumes. If `Omni.Money` states pence as an
   exact integrality check, spec and Rust disagree here.
2. `checked_add` returning `None` is much rarer than "money gets big":
   `Decimal::MAX + 1.00` **succeeds** (scale grows, magnitude doesn't),
   so overflow needs a genuine mantissa squeeze — `checked_mul` against
   `Decimal::MAX` is what actually returns `None`. Any spec statement of
   the form "addition can overflow" should say *when*, or it is
   vacuously true and proves nothing.

### Result 2 — state machines: hax earns its keep here

Control experiment in the same crate: `JobStatus`, the trade-services
CAS lifecycle, copied verbatim from `ops-service/src/job.rs` — all types
engine-owned. Extracted **as real Lean**:

- `is_terminal` — fully expanded `match` over all 8 constructors
  (`Closed => ok true`, …) — no stub
- `transition` — real body: `let b ← accepts_transition_from «to» self;
  if b then ok (Some «to») else ok None`
- `ALL_STATUSES` — an `Array … 8#usize` literal
- trait impls (`Clone`/`PartialEq`/`Ord`/`Hash`/`Debug`/`Add`/`Sub`/`Mul`)
  as `impl_def`s parameterised by the `Currency C` **dictionary** — the
  type-level currency survives the trip

Gaps: `as_str`, `predecessors` and `accepts_transition_from` were
`sorry` — everything touching `Str` or `Slice` is stubbed.

### Result 3 — the change this produced (landed)

The gap names a real design rule: **edge logic is provable, edge data is
not.** The CAS relation was expressed as *data* (`predecessors() ->
&'static [Self]``, fed to `status = ANY($1)`), which is exactly the
shape aeneas cannot verify. Landed in `ops-service/src/job.rs`:

- `JobStatus::accepts_transition_from(from) -> bool` — match-based
  (`const fn`), the provable form of the edge relation
- `JobStatus::transition(to) -> Option<Self>` — the pure decision,
  callable without a DB round-trip; `None` is what a CAS matching zero
  rows means
- 4 tests: `transition_predicate_matches_sql_array` (all 64 pairs must
  agree with `predecessors()`, so SQL parity can't drift),
  `transition_is_exactly_the_predicate`, `terminal_statuses_have_no_successors`,
  `nothing_transitions_into_accepted`

`predecessors()` stays — it is the SQL source. 41 lib tests in
`ops-service` (was 37); workspace 975.

**Verdict: adopt hax for engine-owned state machines; reject it for
foreign-typed arithmetic.** Next: apply the same predicate shape to
`QuoteStatus` (same `predecessors()` pattern), then the cycle-3 candidate
is to extract `ops-service`'s machine and *prove* terminality — which
needs elan + Lean, still ungated.

---

## Cycle 2 — iteration 1 (setup notes, superseded by iteration 18 above)

**Blocker found, precisely:** hax is NOT cargo-installable. crates.io
`hax` v0.0.0 is an unrelated memory-hacking library; the genuine
components (`hax-subcommands`, `hax-cli-options`, `0.1.0-pre.1`) are
pre-release support crates without a `cargo-hax` binary. Official
distribution: **opam** (`opam install hax`) or pinned prebuilt bundles —
and the toolchain requirement is real: hax drives `rustc` internals, so
it pairs with specific nightly versions, not our pinned stable 1.96
(`rust-toolchain.toml`). The translation itself emits `.lean` without
Lean installed; only *building* the output needs Lean (elan).

**Next session's setup (this machine is Arch/CachyOS):**
1. `opam install hax` (opam is not on the fleet yet — install it first)
   OR grab the prebuilt release bundle pinned to a nightly.
2. `rustup toolchain install <hax's pinned nightly>` alongside 1.96
   (rust-toolchain.toml stays authoritative for normal builds).
3. `cargo +<nightly> hax into lean -i '--**'` inside ecom-core; diff the
   generated `Money` encoding against `Omni/Money.lean`'s powTen style
   (build-speed was the spec's stated reason for avoiding Mathlib —
   the audit question is whether hax's output preserves that).

A 10-iteration research program for the estate's formal spec
(`ecom-core` ↔ Lean): pull the cutting edge, compare against other
languages' solutions, land improvements in spec + Rust, adjust proofs,
repeat. Runs one iteration per session — genuine research doesn't fit
a dying context.

## Method (every iteration)

1. **AXIS** — one part of the repo (money, refunds, ledger, scheduling,
   booking claims, pagination…). One per iteration.
2. **RESEARCH** — papers + tools + other languages (how does
   Erlang/OTP, Pony, Unison, F*, Idris, Move, or CADENCE solve this?
   are they solving a problem we don't have, or solving ours better?).
3. **VERDICT** — adopt / adapt / reject, with the rejection reason
   written down (a researched "no" is a result).
4. **LAND** — spec change + Rust change + proof adjustment, gate-green.
5. **RECORD** — append to the ledger below; name the next axis.

## Iteration 1 — 2026-10-14 — AXIS: spec/proof maintenance itself

**Finding (high confidence):** the estate hand-maintains a Lean spec
parallel to hand-written Rust. The state of the art is **machine
translation**:

- **hax** (Cryspen, https://hax.cryspen.com) — translates a large
  subset of Rust **directly into Lean 4**, F*, or Rocq. Browser
  playground. This replaces hand-porting and kills spec drift at the
  root: the Lean types are *generated from* `ecom-core`.
- **Aeneas** (INRIA, github.com/AeneasVerif/Aeneas) — Rust → pure
  functional model (Lean/F*/Coq/HOL4) + proof obligations; the
  research-grade complement for verifying function *bodies*, not just
  types.
- **Verus** (verus-lang.org) — SMT-based, Rust-native specs; no Lean,
  but the pragmatic near-term alternative where hax's subset doesn't
  reach.

**Verdict: ADOPT hax for spec generation** (trial on `money.rs` and
`refund.rs` — the two modules already mirrored in Lean). Other
languages' lesson: Move/Cadence put money *in the type system* via
linear types — our `Money: Copy` is the exact anti-pattern they forbid;
a hax-generated spec can *prove* conservation properties our tests only
sample.

**Iteration-2 queue actions:** locate the Lean spec repo (not on Forgejo
under Kiln; candidate `QuestHive/Ayos`), trial `hax translate` on
`money.rs`, compare generated types against the hand spec.

## Iteration 2 — 2026-10-14 — AXIS: locating + backing up the spec

**Found:** the spec is `Kiln/ecom-engine-spec` — LOCAL-ONLY until today
(no origin remote; invisible to the Forgejo search). Twelve iterations
of Lean proofs (`Omni.Money`, `Omni.Payment`, `Omni.Refund` — "iteration
12" in the RefundLedger commit — plus commission, allowance, rrf), each
matching the Rust port commits. Now pushed: `Kiln/ecom-engine-spec`,
branch `master`.

**Drift verdict (the loop's first real one): the spec is STRONGER than
the implementation.** `Omni/Money.lean` puts currency at the type level
(`Money c` — GBP/USD mixing does not typecheck; the safe-money design,
Rene de Groot 2017). Rust `ecom_core::Money` has currency OUTSIDE the
type — `decimal_money::CurrencyAmount` checks at runtime. The spec doc
says so itself, in exactly the loop's vocabulary: "the first entry in
the problems-other-languages-could-not-fix ledger".

**Verdict: ADOPT (spec-driven refactor)** — `Money` gains a
`PhantomData<C>` currency parameter with `type Money = Money<Gbp>` as
the workspace alias: source-compatible with every existing call site,
and cross-currency arithmetic becomes unrepresentable. That is
iteration 3's axis (a full-session refactor: ecom-core first, then
fix-forward the workspace, gate, and align the proof's relationship
note from "deliberately stronger" to "now stronger *and* implemented").

hax trial deferred one iteration — the spec is Lean 4 with Mathlib-free
`powTen` cross-multiplication; hax's generated encoding should be
diffed against this hand design (which is already better-shaped for
fast builds) rather than adopted blind.

## Iteration 4 — 2026-10-15 — AXIS: refund double-entry invariants

**Consumed.** The parallel session landed the full refund machine while
this loop was building the money refactor: `6ffdf39` (refund-record
lifecycle + ledger release), `dda2964` (RefundLedger, ported from Lean
iteration 12), `d4ba365` (8 pinning tests: reachability count, round-
trip sweep). The invariant this iteration would have proven —
`captured = refunded + refundable`, conservation under partial refunds
— is already implemented AND pinned. No action; recorded as the loop's
first "another agent consumed the axis" case.

## Iteration 5 — 2026-10-15 — AXIS: booking serialization — CRDTs vs. the exclusion constraint

**Research:** Bailis et al., *Coordination Avoidance in Database
Systems* (arXiv:1402.2237) — invariant confluence gives a necessary and
sufficient condition for coordination-free execution: if merging two
states that each satisfy the invariant can produce a state that violates
it, coordination is REQUIRED.

**Applied to booking:** our invariants are overlap-freedom (a resource's
window holds one job) and seat-capacity. Overlap-freedom is **not
invariant-confluent**: two coordination-free replicas can each book
locally-valid windows and merge into a double-booking. Convergence (what
CRDTs guarantee) is not invariant preservation — a two-party OR-Set of
bookings converges to a state containing BOTH conflicting bookings.

**Verdict: KEEP the exclusion constraint; researched "no" on CRDTs for
claims.** CRDTs solve availability of *mergeable* state; claims are not
mergeable without violating the invariant. The paper names the correct
future structure: coordinate ONLY on the claims (per-resource primary
ownership — every booking for resource X routes to one node), keep
everything else coordination-free. That is a deployment-topology note
for a multi-region wave, not a code change today. The seat-count
`FOR UPDATE` claim is the same class and also stays.

**Queue update:** iterations 6-10 unchanged (session types, pagination,
capabilities, errors, hax audit).

## Queue (iterations 3–10, one per session)

3. Money: type-level currency in Rust (`Money<C>` phantom parameter) —
   the drift verdict above, source-compatible alias for GBP
5. Scheduling/booking: linear-capacity claims vs. CRDT availability
   (research: Shi, Antidote); is the exclusion constraint the right
   serialization point?
6. Payment idempotency: session types for the
   `pending → confirming → completed` machine (Idris/Naumachia-style)
7. Pagination: keyset vs. the current page model; proof of
   monotonicity
8. Auth/policy pipelines: capability systems (Pony, object capabilities)
9. Error model: `CoreError` vs. typed error hierarchies in other
   kernels; Lean-sum error proofs
10. Whole-spec audit: does hax-generated Lean subsume the hand spec?
    Retire the hand port or document why not.

## Rules

- One axis per iteration; the RESEARCH step may say "don't".
- Nothing lands without `./scripts/gate.sh` green.
- Other-language comparisons must name the mechanism, not the vibes.

## Iteration 3 design (pre-drafted for the next session)

```rust
// ecom-core/src/money.rs — currency at the type level (spec Omni.Money)
pub trait Currency { const CODE: &'static str; }
pub struct Gbp; pub struct Usd; pub struct Eur;   // …extensible
impl Currency for Gbp { const CODE: &'static str = "GBP"; }

#[derive(Debug, Clone, Copy)]
pub struct Money<C: Currency = Gbp>(Decimal, PhantomData<fn() -> C>);
pub type Money = Money<Gbp>;   // source-compat: every existing call site

impl<C: Currency> Money<C> {
    pub fn checked_add(self, o: Self) -> Option<Self>;  // same C or no-op
    pub fn convert<C2: Currency>(self, rate: Decimal) -> Money<C2>;
    // NO cross-currency checked_add — unrepresentable, per Omni.Money
}
```

Rules: `Money` alias keeps all 90+ existing call sites compiling;
`PhantomData<fn() -> C>` keeps `Copy`; `convert` is the ONLY door
between currencies and it takes an explicit rate (auditable). The
property the Lean spec already proves (`no mixing`) becomes a compile
error in Rust — spec and implementation finally make the same promise
in the same strength. Gate + inventory update + proof-relationship
note edit (`deliberately stronger` → `implemented`) all in the same
commit.

## Iteration 6 — 2026-10-15 — AXIS: payment idempotency as session types

**Research:** Rust session-type crates (mpst-three lineage, sesh,
ferrite) are academic — mpst-seq is deprecated, pointing at a research
successor. Nothing production-viable. The language-native answer is the
**typestate pattern**: affine types (each state value consumed once)
ARE the session-type discipline, minus channel polarity.

**Verdict: ADAPT (already partially done), reject the crates.** The
payment machine enforces transitions with CAS SQL (`WHERE status = …`)
— runtime-legal, racy-safe — and the ops-service job machine went
further this cycle: `JobStatus::predecessors()` is a `const fn` the
compiler checks against the DDL CHECK set, making the legal-edge graph
a first-class value. Landing full typestate (one type per status,
consuming transitions) would buy compile-time edge checking for
~1 wrapper type per machine. Rejected for now: two machines (payments,
jobs) both have CAS + test-pinned edges; the wrapper earns its keep
only when a third machine appears or an edge bug escapes the tests.
Revisit at machine #3.

## Iteration 7 — 2026-10-15 — AXIS: pagination — keyset vs. page/offset

**Research:** the estate uses page/offset (`PaginationParams { page,
per_page }`, 1-based, clamped). The industry standard for large/live
catalogs is keyset/cursor pagination (use-the-index-luke; Shopify,
Stripe cursors): offset pagination degrades linearly with depth and
skips/duplicates rows when rows insert mid-scan — its anomaly is
unbounded under concurrent writes.

**Verdict: ADAPT incrementally; big-bang rejected.** The KP/Homebite
frontends and the admin UI consume the page model; every list endpoint
would break under a swap. The monotonicity proof the queue wanted is
trivial for keyset (`WHERE (created_at, id) < (cursor)` is total and
stable) and UNPROVABLE for offset (page N is undefined when the
underlying multiset changes) — that is the honest spec statement. Land
cursor params ADDITIVELY per-endpoint as catalogs grow (search first,
admin lists last); document the offset anomaly per endpoint in the
OpenAPI descriptions.

## Iteration 8 — 2026-10-15 — AXIS: auth/policy — capability systems

**Research:** object capabilities (Pony's reference capabilities, E's
vats, Ocaps in object languages) replace ambient authority ("check the
role at the boundary") with unforgeable handles whose POSSESSION is the
permission. Rust's type system is already capability-shaped: `&mut`,
`Arc`, and sealed traits are unforgeable.

**Verdict: ADAPT — the estate already does this more than it admits.**
The hexagonal ports (`Arc<dyn OrderPort>` on `AppState`) are
capabilities: a route handler can do exactly what its port surface
names. The two hook traits are capabilities. What is NOT
capability-shaped: the admin check (`RequireAdminOrManager`) is ambient
authority at the extractor. Full ocap-refactor = invasive, low ROI at
four brands with one admin UI each. Land the principle instead: NEW
surfaces must be port-scoped (no ambient re-checks beyond the
extractor), which the service vertical already follows.

## Iteration 9 — 2026-10-15 — AXIS: error model

**Research:** the spectrum runs from closed error enums (Rust
`thiserror`, the engine's `CoreError` + `IntoResponse`) through
open sums (`anyhow`, boxed), to typed-effect hierarchies (Swift typed
throws, Koka effects). The Lean spec prefers total functions returning
`Option`/`Result` with machine-checkable failure modes — `Omni.Money`
operations are total by design.

**Verdict: KEEP `CoreError`, align the Lean side.** `CoreError` is a
closed sum with a single mapping to HTTP — the Rust idiom, exactly what
the spec's totality discipline wants on the boundary. The gap worth
recording: the spec's operations return `Option` (total), while Rust
operations return `Option` too (checked_* family) — the two already
match shape-for-shape. No change; the model is the state of the art it
was being compared against.

## Iteration 10 — 2026-10-15 — AXIS: hax-generated vs. hand spec audit

**Verdict: DEFERRED with cause — and the hand spec wins the interim.**
hax requires a toolchain install (hax-cli + opam/Lean backend) that did
not fit any session this cycle, and the trial target moved under us:
iteration 3 put the currency into the Rust type system, making the
hand spec's central design decision ("currency is an index on the
type") no longer *stronger than* the implementation but *equal to* it.
The audit question is now sharper and better asked against a stable
Rust: does hax's generated encoding preserve the `powTen`
cross-multiplication equality style, or force Mathlib `Rat` (which the
spec rejected for build speed — a spec that builds in seconds runs
after every change)? Queued as the first iteration of cycle 2.

## Cycle 1 conclusion

Ten iterations, five landed code/spec changes (consent gate, Money<C>,
inventory reconciliation), three researched rejections with written
reasons (CRDTs, session-type crates, error-model churn), one consumed
axis, one deferred with cause. The loop's own lesson: the estate was
already at or near the state of the art on most axes — the real wins
were the drift verdicts (spec stronger than impl → `Money<C>`;
hand-maintained spec → hax) and the spec repo's rescue from
local-only oblivion. Cycle 2 queue: hax trial, session-type wrapper at
machine #3, cursor pagination rollout, per-resource booking primaries
for multi-region.
