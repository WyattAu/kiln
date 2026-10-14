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

## Queue (iterations 2–10, one per session)

2. Locate Lean spec; hax trial on `money.rs` (spec generation)
3. Money: exact-decimal semantics vs. other languages' money libs
   (JS BigDecimal, Haskell's `Dhall`-style units, Zig's fixed-point);
   property: no `f64` anywhere, conservation proofs in Lean
4. Refund ledger: double-entry invariants (Lean proof that
   `captured = refunded + refundable` holds in every constructor) —
   compare GitLab's refund-service postmortems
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
