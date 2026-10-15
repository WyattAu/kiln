# Spec Research Loop — papers → solutions → spec → proofs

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
