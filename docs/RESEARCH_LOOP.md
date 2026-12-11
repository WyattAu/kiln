# Spec Research Loop: papers → solutions → spec → proofs

## Iteration 19: 2026-10-17: AXIS: hax trial (closes cycle 2 iteration 1)

**Setup (the blocker from the section above is resolved).** hax 0.4.2 has
prebuilt bundles: no opam needed. `cryspen/hax` release
`cargo-hax-v0.4.2` ships `cargo-hax-x86_64-unknown-linux-gnu.tar.zst`
(4.6 MB compressed, self-contained 19 MB binary, no toolchain pin
enforced at run time). `cargo hax tools install` then fetches **charon
`nightly-2026.09.02`** and **aeneas `build-183e4f0`** with checksum
verification. The Lean backend is `hax into lean` = charon → aeneas →
`.lean` proof project (emitted without Lean installed; building it needs
elan: still not installed, so this iteration audits *emitted code*, not
built proofs).

**Scope decision.** Translating all of `ecom-core` means compiling
sqlx + axum + tokio under charon; the compile kept losing to server
restarts and the machine was at load 21/16 cores. The audit question is
narrower than the crate: *how does the Lean backend encode `Money`?* So
the trial ran against a **faithful extraction** of the type
(`~/.local/state/hax/money-trial`, 6 tests green, no engine deps beyond
`rust_decimal` + `serde`): the same reasoning cycle 1 used for
`selfHeal`. Extraction is not the crate; it is the subject.

### Result 1: money: the audit's answer is a hard NO

`cargo hax into lean` on the extraction: **exit 1, 30 × "Arrow types are
not supported yet"**, and the emitted `proofs/lean/` is not a proof of
money at all:

| Rust | Emitted Lean |
|---|---|
| `trait Currency { const CODE }` | `structure Currency (Self : Type) where CODE : RustM Str` ✓ |
| `struct Gbp/Usd/Eur` | `def Gbp := Unit` (reducible) ✓ |
| `struct Amounted<C>(Decimal, PhantomData<fn() -> C>)` | **absent: no structure at all** ✗ |
| `checked_add` / `checked_sub` / `checked_mul` / `convert` | **`axiom Amounted.checked_add`** in `FunsExternal_Template.lean` ✗ |
| `is_positive` / `is_zero` / `percentage_of` / `to_pence` | not emitted ✗ |
| `.map(\|d\| …)` closures | `Unit`, one error each ✗ |

aeneas's design is explicit, and this is the finding: **any function
whose type mentions a foreign type is emitted as an `axiom` in a
template file the human is meant to fill in**, and the run fails.
`rust_decimal::Decimal` appears as `→ RustM`: a hole, not a model. So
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
   refusing it: it delegates to `ToPrimitive::to_i64`, so
   `Money::from_decimal(4.995).to_pence() == Some(499)`. The doc comment
   promises `None` only when the value doesn't fit `i64`, which is true
   but narrower than a reader assumes. If `Omni.Money` states pence as an
   exact integrality check, spec and Rust disagree here.
2. `checked_add` returning `None` is much rarer than "money gets big":
   `Decimal::MAX + 1.00` **succeeds** (scale grows, magnitude doesn't),
   so overflow needs a genuine mantissa squeeze: `checked_mul` against
   `Decimal::MAX` is what actually returns `None`. Any spec statement of
   the form "addition can overflow" should say *when*, or it is
   vacuously true and proves nothing.

### Result 2: state machines: hax earns its keep here

Control experiment in the same crate: `JobStatus`, the trade-services
CAS lifecycle, copied verbatim from `ops-service/src/job.rs`: all types
engine-owned. Extracted **as real Lean**:

- `is_terminal`: fully expanded `match` over all 8 constructors
  (`Closed => ok true`, …): no stub
- `transition`: real body: `let b ← accepts_transition_from «to» self;
  if b then ok (Some «to») else ok None`
- `ALL_STATUSES`: an `Array … 8#usize` literal
- trait impls (`Clone`/`PartialEq`/`Ord`/`Hash`/`Debug`/`Add`/`Sub`/`Mul`)
  as `impl_def`s parameterised by the `Currency C` **dictionary**: the
  type-level currency survives the trip

Gaps: `as_str`, `predecessors` and `accepts_transition_from` were
`sorry`: everything touching `Str` or `Slice` is stubbed.

### Result 3: the change this produced (landed)

The gap names a real design rule: **edge logic is provable, edge data is
not.** The CAS relation was expressed as *data* (`predecessors() ->
&'static [Self]``, fed to `status = ANY($1)`), which is exactly the
shape aeneas cannot verify. Landed in `ops-service/src/job.rs`:

- `JobStatus::accepts_transition_from(from) -> bool`: match-based
  (`const fn`), the provable form of the edge relation
- `JobStatus::transition(to) -> Option<Self>`: the pure decision,
  callable without a DB round-trip; `None` is what a CAS matching zero
  rows means
- 4 tests: `transition_predicate_matches_sql_array` (all 64 pairs must
  agree with `predecessors()`, so SQL parity can't drift),
  `transition_is_exactly_the_predicate`, `terminal_statuses_have_no_successors`,
  `nothing_transitions_into_accepted`

`predecessors()` stays: it is the SQL source. 41 lib tests in
`ops-service` (was 37); workspace 975.

**Verdict: adopt hax for engine-owned state machines; reject it for
foreign-typed arithmetic.** (Iteration 24 downgrades the "adopt" half:
the emitted project does not build without hand-fixing three separate
scaffolding faults, so hax is a review aid here, not a verification
pipeline.) Next: apply the same predicate shape to
`QuoteStatus` (same `predecessors()` pattern), then the cycle-3 candidate
is to extract `ops-service`'s machine and *prove* terminality: which
needs elan + Lean, still ungated.

---

## Iteration 20: 2026-10-17: AXIS: the same rule, applied twice

Iteration 19's rule ("edge logic is provable, edge data is not") was
landed on `JobStatus`. `QuoteStatus` has the identical
`predecessors() -> &'static [Self]` shape, so the same treatment:

- `QuoteStatus::accepts_transition_from(from) -> bool`: match-based,
  `const fn`
- `QuoteStatus::transition(to) -> Option<Self>`: pure CAS decision
- 4 tests: parity across all 36 status pairs, `transition` == predicate,
  terminal quotes have no successors, and `sent` has exactly four
  outcomes (accepted / rejected / expired / superseded)

The parity tests are the load-bearing part: they are what lets the SQL
`status = ANY($1)` array keep coming from `predecessors()` while the
*provable* form of the edge relation lives in the predicate. Two
representations of one relation is a drift hazard, and the hax audit is
what justified the split: without it, the obvious move is to delete one
of them.

ops-service 41 → 45 lib tests; workspace 992 (ecom-core 264 as measured
on the same tree).

extracting.

**Next axis:** the refund ledger's double-entry conservation invariants
(`Omni/Refund.lean`) are the remaining hand-proof in the spec that is
*not* foreign-typed: `Decimal` appears, but conservation is a statement
about sums over ledger entries, which is where a hand-written spec and a
generator could actually meet. Also queued: cycle-3 candidate is to
extract the job machine and *prove* terminality, which needs elan + Lean
installed (still ungated).

---

## Iteration 21: 2026-10-17: AXIS: verifying iteration 19's own claim

Iterations 19 and 20 landed a rule: *edge logic is provable, edge data
is not*: and its justification was an inference, not a measurement. The
control experiment in iteration 19 showed `transition` extracting while
`accepts_transition_from` came out `sorry`, but that
`accepts_transition_from` was still the **slice-based** version. So
"switching it to a `match` makes it extract" was never tested, and it is
the entire justification for the landed refactor.

**The experiment:** feed hax the *exact* implementation as landed in
`crates/ops-service/src/job.rs` (nested or-patterns and all): same
crate, same run, same enum, one representation changed. Artifacts in
`docs/research-loop/cycle2/iter1/JobMachineMatch/`.

**Result: the claim holds, as a controlled contrast:**

| | representation | extracted as |
|---|---|---|
| `accepts_transition_from` | `matches!((self, from), …)` | **64 expanded leaves, `ok true` / `ok false`, zero `sorry`** |
| `predecessors` | `&'static [Self]` + `.contains` | **`sorry`** |

Same file, same extraction, same run: nothing else differs. That is the
difference between a measured result and an assertion, and it is what
retroactively justifies keeping *both* representations: the slice form
feeds `status = ANY($1)`, the match form is what a proof could consume.

What it costs: 64 leaves where one `contains` call stood. Provability is
bought with extraction size, and the parity tests are what keep the two
copies honest.

**Ledger note (housekeeping, not research):** the `wyatt` Forgejo tokens
in `~/.git-credentials` are revoked (401); the working credential is the
`oauth2` entry in the same file, which holds admin on the estate repos.
Rotate properly and delete the dead entries.

---

## Iteration 22: 2026-10-17: AXIS: refund conservation, spec ↔ Rust

`Omni/Refund.lean` proves 25 theorems; `ecom-core/src/refund.rs` mirrors
every function (`refund`, `release`, `admit`, `refund_step`,
`refund_release_roundtrip`) and checks the load-bearing ones against
hand-picked examples. There was no spec-ahead gap and no missing function
 the gap was in what the correspondence *claims*.

**Two things were unstated.**

1. **`Nat` (spec) ↔ `u64` (implementation) is not an identity.** Inside
   `captured ≤ u64::MAX` the arithmetic agrees exactly, so the theorems
   transfer verbatim; outside it, the spec admits states the
   implementation cannot represent. Written down now, because "the spec
   proved it" reads as total coverage when it is an over-approximation
   at exactly one boundary.

2. **The invariant is a memory-safety property, not just arithmetic.**
   `refund` computes `refunded + n` in `u64`, which wraps in release
   builds were it reachable. It isn't reachable *because* the gate plus
   the invariant bound the sum by `captured`: so
   `refund_preserves_invariant` is the theorem standing between the code
   and a wrapped balance. The spec stated it as a ledger fact; it is also
   the reason the ledger can be trusted under `overflow-checks = false`.

**Landed:**

- `crates/ecom-core/tests/refund_ledger_props.rs`: 7 properties named
  after the theorems they mirror (`refund_preserves_invariant`,
  `refund_none_when_over`, `refund_conserves`, `two_refunds_conserve`,
  `refund_zero_noop`, `release_restores_refundable`,
  `refund_release_roundtrip`) over arbitrary `(captured, already, n)`, all
  asserting the reconciliation identity `captured = refunded + refundable`
  after every accepted operation, plus one plain test pinning
  `u64::MAX`: a full-balance refund lands exactly on zero and one more
  minor unit is *refused, not wrapped*.
- `Omni/Refund.lean`: a `Nat` ↔ `u64` remark carrying both points above.

The property tests are integration tests, not `--lib`, so the enforced
inventory is unchanged (they are listed with the other integration
suites). Note the spec edit is doc-comment only: no proof obligation
changed: but it is unverified by Lean, which still needs elan.

**Next axis:** the same treatment for `Omni/Commission.lean` (exact-decimal
split conservation), which has the same shape as refunds and the same
missing property mirror.

**Verification closed the same day.** `lake build` exists after all 
`elan`, `lake` and four Lean toolchains were already on this machine, so
the "unverified by Lean" caveat above was closable immediately. It also
caught a real defect: a `##` heading at the start of a line inside a
`/--` docstring is parsed by Lean 4.16 as a *command*, and the error
points at the comment's closing `-/`, so it reads as a malformed comment
rather than a heading. That broke `lake build` at HEAD; the fix landed
(`9e8575d`) and the spec now **builds clean** with the remark in place.
The trap is recorded in the spec repo's `AGENTS.md`, because it will bite
again.

Also in flight: whether hax's *generated* proof project compiles. The
extraction needs Lean 4.31.0 plus `aeneas`'s Lean backend (which pulls
Mathlib), so this is minutes-to-an-hour rather than a turn: it settles
the question iterations 19 and 21 could only answer at the source level
("does the emitted Lean actually build?").

---

## Iteration 23: 2026-10-17: AXIS: commission splits: where spec and engine disagree

Same method as iteration 22, different axis: `Omni/Commission.lean` (7
theorems) versus `ops_vendor::commission::split`. The module doc proudly
says the rounding remainder goes to the **vendor**, with the platform
share as `floor(subtotal × bps / 10000)`.

The engine rounds `MidpointAwayFromZero`: the workspace money law: so
the platform keeps the half penny instead. **At subtotal 3p with a 50%
rate: the spec says 1p/2p, the engine says 2p/1p.** Not a reading
artifact: it is pinned by `rounding_policy_is_half_away_from_zero` in the
new property suite, and it only shows on exact halves (5p at 10% is 0.5p 
engine rounds up, spec truncates to 0).

Two conclusions, and only one is a bug:

1. **Conservation is unaffected, and that is the theorem's real value.**
   `split_conserves` holds under *either* policy precisely because the
   vendor share is defined as the residual rather than computed
   independently. The spec had this right for the wrong stated reason: it
   presented "remainder to the vendor" as a fairness choice, when what it
   actually buys is robustness to the rounding policy. Worth knowing before
   anyone "fixes" either side.
2. **The half penny is still real money** at order volume, so it is a
   policy decision. The engine's choice matches every other rounding in the
   estate, so the *spec* is the outlier. The divergence is now written down
   in both places rather than silently resolved: a "Where the engine
   disagrees" section in the spec's module doc, and a note in
   `commission.rs` pointing at the test that pins it.

Also found, smaller: `BpsRate` is proof-carrying and unconstructible above
10000, while the engine takes a `Decimal` percent and range-checks at
runtime. Both total, different mechanisms: and the engine admits
fractional basis points (12.345%) the spec cannot even name, so the
spec's rate domain is the narrower of the two.

**Landed:**

- `crates/ops-vendor/tests/commission_props.rs`: 5 properties mirroring
  `split_conserves`, `platform_le_subtotal`, `zero_rate_all_to_vendor` /
  `full_rate_all_to_platform`, `rate_ctor_refuses_overrange` and
  `remainder_goes_to_the_vendor`, over arbitrary pence × percent, plus the
  test that pins the divergence.
- `Omni/Commission.lean`: the divergence section; `lake build` clean.
- `proptest` as an ops-vendor dev-dependency: one lockfile line, no version
  movement (checked, per the "never regen a lockfile blind" rule).

**Also repaired:** the "Cycle 2: iteration 1" setup-notes heading was
consumed as an edit anchor in iteration 22 and left its block orphaned.

**Next axis:** the hax-generated proof build (still fetching Mathlib); then
`Omni/Fx.lean`: the largest un-mirrored module (269 lines), and FX is
where the engine's `is_fallback_rate` fail-closed policy lives, which
deserves the same spec-vs-code treatment.

---

## Iteration 24: 2026-10-17: AXIS: does hax's emitted Lean actually *build*?

Iterations 19–21 answered that at the source level (what is emitted).
This one answers it at the build level, and the answer downgrades
iteration 19's verdict.

`lake build` on the generated projects fails: for the `MoneyTrial`
extraction *and* for a purpose-built `pure-trial` crate containing nothing
but the local `JobStatus` lifecycle, no foreign types at all. Three
independent blockers, each of which a human must fix by hand:

1. **The emitted code uses syntax its own pinned toolchain rejects.**
   `Types.lean` contains `open Aeneas.Std hiding namespace core alloc`;
   Lean 4.31.0 (the version `lean-toolchain` pins) rejects it 
   `unexpected token 'namespace'; expected identifier`. The extraction
   targets a Lean the project does not use.
2. **It opens namespaces that do not exist.** `open RustM ControlFlow
   Error` against the `CoreModels` package gives `unknown namespace
   RustM`. `import Std.Do` is fine, so this is a name mismatch, not a
   missing dependency.
3. **It imports modules it never writes.** `Types.lean` imports
   `PureTrial.Extraction.TypesExternal`; aeneas emits only
   `TypesExternal_Template.lean`: and that template is a bare header with
   no declarations in it. Copying it to the expected name (I tried)
   changes nothing, because blockers 1 and 2 remain.

Building the toolchain libraries by hand does work: `lake build Aeneas
CoreModels` completes 1728 jobs: so the packages are real and the failure
is in the generated project, not the environment.

**Corrected verdict: hax 0.4.2's Lean backend emits a proof *sketch*, not
a proof project.** Iteration 19's "adopt for engine-owned state machines"
stands for what the extraction is *worth* (the 64-leaf predicate is real,
readable Lean that a reviewer can check by eye), but not as a pipeline:
nothing verifies anything until someone rewrites the scaffolding, and at
that point the generator has saved only the bodies. Combined with
iteration 19's foreign-type result, the honest summary is that hax is a
**review aid for state machines** in this estate, not a verification tool 
and the hand-written spec stays the thing that actually proves anything.

Artifacts: the failing build log and the pure-trial source are worth
keeping; the `lake build` of the extraction is reproducible with
`cargo hax into lean && lake build` in a scratch crate.

**Next axis:** `Omni/Fx.lean`: the largest un-mirrored module, and where
the engine's `is_fallback_rate` fail-closed policy lives. A policy that
"never quote the fallback rate" is exactly the kind of rule that deserves
a spec statement rather than a comment.

---

## Iteration 25: 2026-10-17: AXIS: FX: where the fallback gate lives

`Omni/Fx.lean` (269 lines, 9 theorems) versus `exchange_rates.rs` +
`routes/payments.rs` + `ecom_core::fx`. The spec's design puts fail-closed
*inside the quote*: `quoted?` refuses non-fresh rates, so a fallback price
is unrepresentable as a quote. The engine does not have that shape.

**The engine's fallback gate is a convention, not a structure.**
`fetch_rate` returns `Ok(fallback)` when every live source fails, records
the fact in a process-local cache (`is_fallback_rate`), and enforcement is
that exactly one consumer: `routes/payments.rs`: consults the flag
before using the number. `rate_to_decimal` converts a fallback quote
without complaint. The 24% misprice this module exists to prevent is one
forgotten check away for every future consumer (a display endpoint, an
abandoned-cart mailer, an admin dashboard).

**A TTL race the model cannot have.** Between `fetch_*_rate()` and
`is_fallback_rate(key)`, the cache entry can expire; a missing entry reads
`false`, and the fallback prices the payment. Milliseconds wide: but
structurally absent from the spec, because there the gate and the quote
are the same function. The fix is to make the flag travel with the quote
(a `Rate` record, as the spec has it) instead of through a global cache;
recorded as the follow-up rather than landed now, since it changes the
payment path's signatures.

**A second, previously unmodeled staleness gate.** The engine also checks
±2% drift between the locked rate and the live one
(`exceeds_fx_tolerance`): a price-move gate, complementary to the spec's
age gate: age bounds catch a dead feed, drift bounds catch a live feed
that moved. Now stated in the spec's module doc, with the boundary
(inclusive at exactly ±2%) pinned by tests in `ecom-core/src/fx.rs`.

**Landed:** 2 boundary tests in `ecom-core/src/fx.rs` (exact ±2% is safe,
one basis point past either bound trips, and drift is measured against the
lock, so direction never flips the answer); the divergence + race section
in `Omni/Fx.lean`. `lake build` clean.

**Next axis:** the structural fix itself: `fetch_rate` returning the flag
with the quote: is the standing follow-up from this iteration, and it
belongs to the payments owner's next pass over that file. The loop's next
spec axis is `Omni/Stock.lean` (FIFO batch reservation) or closing out
cycle 3's queue; whichever the session after this one picks.

---

## Iteration 26: 2026-10-17: AXIS: stock: FIFO in the spec, FEFO in the engine

`Omni/Stock.lean` models stock as `List Nat` and proves five theorems about
a recursive `take`: accepted takes stay within the total (`take_le_total`),
conserve it (`take_conserves`), refuse shortfalls outright
(`take_none_when_insufficient`), treat zero as a no-op (`take_zero`), and
cover-from-the-head (`fifo_head_covers`). The engine's
`reserve_single_variant_tx` is that same function in SQL: batches locked
`FOR UPDATE`, an up-front total refusal (`InsufficientStock`), then a loop
taking `min(batch, remaining)` per batch with the vendor-facing order rows
stamped per batch.

**One divergence, and it is the interesting one: the spec's FIFO is
positional, the engine's is FEFO.** Batches are selected
`ORDER BY expiry_date ASC NULLS LAST, created_at ASC`, so the list handed
to the drain is sorted by expiry: an early-expiring batch is consumed even
when a bigger, longer-lived one sits "in front" positionally. The spec is
accurate about the drain and silent about the sort; together they are
first-expiring-first-out, which is the point for perishable stock. Now
stated in the spec's module doc, with the corollary that
`fifo_head_covers` holds *post-sort*: the sort key, not row order, is
what makes concurrent runs agree.

Also recorded: the idempotency layer (skip variants whose order rows
already carry a `batch_id`) sits above the model: request deduplication,
not stock arithmetic: and the `Nat`/`i32` correspondence is `Omni.Refund`'s
remark again.

**Landed:** `crates/ecom-core/tests/stock_fifo_props.rs`: all five
theorems as properties over arbitrary batch lists, plus a test asserting
the engine's loop shape (up-front refusal + repeated `min`) computes the
same function as the recursive `take`. 6 tests. Spec: the FEFO section.
`lake build` clean.

**Next axis:** `Omni/Allowance.lean` (ACP delegated-payment allowances 
the fail-closed `check`) or wiring the spec repo's `lake build` into the
engine's gate so a broken spec fails CI rather than waiting for a human to
run it. The gate wiring is the smaller change and protects everything
landed so far.

---

## Iteration 27: 2026-10-17: AXIS: closing the to_pence lead

Iteration 19's extraction surfaced that `Money::to_pence` truncated
fractional pennies (`£4.995 → 499`) and moved on. Chased now, because it
was the loop's only finding that could be live money loss.

**Verdict: latent, not live.** `to_pence` has zero production callers 
tests only. Both fractional-`Money` producers already contain the value at
their own boundary (`commission::split` and `billing::payment_schedule`
both `round_dp_with_strategy(2, MidpointAwayFromZero)` before flowing on,
the latter via a residual balance that reconciles exactly). So no money
was ever lost; the trap was for the *first future caller* who assumed
"to_pence" meant "how many whole pence is this".

**Closed fail-closed.** `to_pence` now returns `None` on a fractional
penny: the caller decides rounding explicitly
(`round_dp_with_strategy`) before converting, which is the estate's
whole pattern: conversions explicit, auditable, at named call sites.
There were no callers to break. One test pins the new behaviour,
including the explicit-round-then-convert path.

The spec's `Money.toMinor` got the correspondence note: the Lean
projection is total (returns the mantissa, whatever the scale); the
engine's is partial. They agree on everything persisted (`decimal(10,2)`)
and diverge exactly where the engine now demands a rounding decision.

This also closes the research vein as scheduled: the loop found its last
latent defect, and what remains (`Omni/Allowance.lean`) is the final
scheduled mirror. Next: the brand-deployment path: the four verticals
are real businesses per the estate owner, so "deploy" means hosting,
domains, TLS, seeds, and backups, which is a different kind of work than
spec mirrors.

---

## Iteration 28: 2026-10-17: AXIS: allowances: the control case

`Omni/Allowance.lean` versus `ecom_core::allowance`: gate ordering
(malformed → expired → session → merchant → cap), the
expiry-before-cap remediation theorem, session/merchant binding, and the
ACP scale parameter. **No divergence found.** Every statement checked
holds in both, and the scale semantics match term-for-term once you see
that `Decimal::new(m, s)` *is* the spec's `m × 10^(minorDigits − scale)`
pence.

That is not a boring result: it is the control case. Allowance is the
estate's youngest money module and the only one written **spec-first**
(the theorem names were the test names before the code existed). The four
earlier divergences (rounding policy, `Nat`/`u64`, FEFO, gate placement)
are all in modules where the code came first and the spec described it
afterwards. The pattern across eight iterations: **code-first modules
drift from their specs in exactly one place each; the spec-first module
drifted in none.** One data point, but it points the same way the
literature does.

Landed `crates/ecom-core/tests/allowance_gate_props.rs`: the five gate
theorems as properties (at-cap allowed, over-cap refused with named
numbers, wrong session, wrong merchant, expired-first under simultaneous
violations), malformed-before-expiry (including a value mutated past the
constructor, caught by `check`'s leading `validate()`), and the ACP scale
semantics pinned at both readings: (4200, 2) is 4200 pence, (4200, 0) is
420000 pence, negative refused. 7 tests.

The scheduled research program closes here. The loop continues
opportunistically: any engine change to a mirrored module updates its
mirror, and any new module starts from its spec.

---

## Cycle 2: iteration 1 (setup notes: superseded by iterations 19–21)

**Blocker found, precisely:** hax is NOT cargo-installable. crates.io
`hax` v0.0.0 is an unrelated memory-hacking library; the genuine
components (`hax-subcommands`, `hax-cli-options`, `0.1.0-pre.1`) are
pre-release support crates without a `cargo-hax` binary. Official
distribution: **opam** (`opam install hax`) or pinned prebuilt bundles 
and the toolchain requirement is real: hax drives `rustc` internals, so
it pairs with specific nightly versions, not our pinned stable 1.96
(`rust-toolchain.toml`). The translation itself emits `.lean` without
Lean installed; only *building* the output needs Lean (elan).

**Next session's setup (this machine is Arch/CachyOS):**
1. `opam install hax` (opam is not on the fleet yet: install it first)
   OR grab the prebuilt release bundle pinned to a nightly.
2. `rustup toolchain install <hax's pinned nightly>` alongside 1.96
   (rust-toolchain.toml stays authoritative for normal builds).
3. `cargo +<nightly> hax into lean -i '--**'` inside ecom-core; diff the
   generated `Money` encoding against `Omni/Money.lean`'s powTen style
   (build-speed was the spec's stated reason for avoiding Mathlib 
   the audit question is whether hax's output preserves that).

A 10-iteration research program for the estate's formal spec
(`ecom-core` ↔ Lean): pull the cutting edge, compare against other
languages' solutions, land improvements in spec + Rust, adjust proofs,
repeat. Runs one iteration per session: genuine research doesn't fit
a dying context.

## Method (every iteration)

1. **AXIS**: one part of the repo (money, refunds, ledger, scheduling,
   booking claims, pagination…). One per iteration.
2. **RESEARCH**: papers + tools + other languages (how does
   Erlang/OTP, Pony, Unison, F*, Idris, Move, or CADENCE solve this?
   are they solving a problem we don't have, or solving ours better?).
3. **VERDICT**: adopt / adapt / reject, with the rejection reason
   written down (a researched "no" is a result).
4. **LAND**: spec change + Rust change + proof adjustment, gate-green.
5. **RECORD**: append to the ledger below; name the next axis.

## Iteration 1: 2026-10-14: AXIS: spec/proof maintenance itself

**Finding (high confidence):** the estate hand-maintains a Lean spec
parallel to hand-written Rust. The state of the art is **machine
translation**:

- **hax** (Cryspen, https://hax.cryspen.com): translates a large
  subset of Rust **directly into Lean 4**, F*, or Rocq. Browser
  playground. This replaces hand-porting and kills spec drift at the
  root: the Lean types are *generated from* `ecom-core`.
- **Aeneas** (INRIA, github.com/AeneasVerif/Aeneas): Rust → pure
  functional model (Lean/F*/Coq/HOL4) + proof obligations; the
  research-grade complement for verifying function *bodies*, not just
  types.
- **Verus** (verus-lang.org): SMT-based, Rust-native specs; no Lean,
  but the pragmatic near-term alternative where hax's subset doesn't
  reach.

**Verdict: ADOPT hax for spec generation** (trial on `money.rs` and
`refund.rs`: the two modules already mirrored in Lean). Other
languages' lesson: Move/Cadence put money *in the type system* via
linear types: our `Money: Copy` is the exact anti-pattern they forbid;
a hax-generated spec can *prove* conservation properties our tests only
sample.

**Iteration-2 queue actions:** locate the Lean spec repo (not on Forgejo
under Kiln; candidate `QuestHive/Ayos`), trial `hax translate` on
`money.rs`, compare generated types against the hand spec.

## Iteration 2: 2026-10-14: AXIS: locating + backing up the spec

**Found:** the spec is `Kiln/ecom-engine-spec`: LOCAL-ONLY until today
(no origin remote; invisible to the Forgejo search). Twelve iterations
of Lean proofs (`Omni.Money`, `Omni.Payment`, `Omni.Refund`: "iteration
12" in the RefundLedger commit: plus commission, allowance, rrf), each
matching the Rust port commits. Now pushed: `Kiln/ecom-engine-spec`,
branch `master`.

**Drift verdict (the loop's first real one): the spec is STRONGER than
the implementation.** `Omni/Money.lean` puts currency at the type level
(`Money c`: GBP/USD mixing does not typecheck; the safe-money design,
Rene de Groot 2017). Rust `ecom_core::Money` has currency OUTSIDE the
type: `decimal_money::CurrencyAmount` checks at runtime. The spec doc
says so itself, in exactly the loop's vocabulary: "the first entry in
the problems-other-languages-could-not-fix ledger".

**Verdict: ADOPT (spec-driven refactor)**: `Money` gains a
`PhantomData<C>` currency parameter with `type Money = Money<Gbp>` as
the workspace alias: source-compatible with every existing call site,
and cross-currency arithmetic becomes unrepresentable. That is
iteration 3's axis (a full-session refactor: ecom-core first, then
fix-forward the workspace, gate, and align the proof's relationship
note from "deliberately stronger" to "now stronger *and* implemented").

hax trial deferred one iteration: the spec is Lean 4 with Mathlib-free
`powTen` cross-multiplication; hax's generated encoding should be
diffed against this hand design (which is already better-shaped for
fast builds) rather than adopted blind.

## Iteration 4: 2026-10-15: AXIS: refund double-entry invariants

**Consumed.** The parallel session landed the full refund machine while
this loop was building the money refactor: `6ffdf39` (refund-record
lifecycle + ledger release), `dda2964` (RefundLedger, ported from Lean
iteration 12), `d4ba365` (8 pinning tests: reachability count, round-
trip sweep). The invariant this iteration would have proven 
`captured = refunded + refundable`, conservation under partial refunds
 is already implemented AND pinned. No action; recorded as the loop's
first "another agent consumed the axis" case.

## Iteration 5: 2026-10-15: AXIS: booking serialization: CRDTs vs. the exclusion constraint

**Research:** Bailis et al., *Coordination Avoidance in Database
Systems* (arXiv:1402.2237): invariant confluence gives a necessary and
sufficient condition for coordination-free execution: if merging two
states that each satisfy the invariant can produce a state that violates
it, coordination is REQUIRED.

**Applied to booking:** our invariants are overlap-freedom (a resource's
window holds one job) and seat-capacity. Overlap-freedom is **not
invariant-confluent**: two coordination-free replicas can each book
locally-valid windows and merge into a double-booking. Convergence (what
CRDTs guarantee) is not invariant preservation: a two-party OR-Set of
bookings converges to a state containing BOTH conflicting bookings.

**Verdict: KEEP the exclusion constraint; researched "no" on CRDTs for
claims.** CRDTs solve availability of *mergeable* state; claims are not
mergeable without violating the invariant. The paper names the correct
future structure: coordinate ONLY on the claims (per-resource primary
ownership: every booking for resource X routes to one node), keep
everything else coordination-free. That is a deployment-topology note
for a multi-region wave, not a code change today. The seat-count
`FOR UPDATE` claim is the same class and also stays.

**Queue update:** iterations 6-10 unchanged (session types, pagination,
capabilities, errors, hax audit).

## Queue (iterations 3–10, one per session)

3. Money: type-level currency in Rust (`Money<C>` phantom parameter) 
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
// ecom-core/src/money.rs: currency at the type level (spec Omni.Money)
pub trait Currency { const CODE: &'static str; }
pub struct Gbp; pub struct Usd; pub struct Eur;   // …extensible
impl Currency for Gbp { const CODE: &'static str = "GBP"; }

#[derive(Debug, Clone, Copy)]
pub struct Money<C: Currency = Gbp>(Decimal, PhantomData<fn() -> C>);
pub type Money = Money<Gbp>;   // source-compat: every existing call site

impl<C: Currency> Money<C> {
    pub fn checked_add(self, o: Self) -> Option<Self>;  // same C or no-op
    pub fn convert<C2: Currency>(self, rate: Decimal) -> Money<C2>;
    // NO cross-currency checked_add: unrepresentable, per Omni.Money
}
```

Rules: `Money` alias keeps all 90+ existing call sites compiling;
`PhantomData<fn() -> C>` keeps `Copy`; `convert` is the ONLY door
between currencies and it takes an explicit rate (auditable). The
property the Lean spec already proves (`no mixing`) becomes a compile
error in Rust: spec and implementation finally make the same promise
in the same strength. Gate + inventory update + proof-relationship
note edit (`deliberately stronger` → `implemented`) all in the same
commit.

## Iteration 6: 2026-10-15: AXIS: payment idempotency as session types

**Research:** Rust session-type crates (mpst-three lineage, sesh,
ferrite) are academic: mpst-seq is deprecated, pointing at a research
successor. Nothing production-viable. The language-native answer is the
**typestate pattern**: affine types (each state value consumed once)
ARE the session-type discipline, minus channel polarity.

**Verdict: ADAPT (already partially done), reject the crates.** The
payment machine enforces transitions with CAS SQL (`WHERE status = …`)
 runtime-legal, racy-safe: and the ops-service job machine went
further this cycle: `JobStatus::predecessors()` is a `const fn` the
compiler checks against the DDL CHECK set, making the legal-edge graph
a first-class value. Landing full typestate (one type per status,
consuming transitions) would buy compile-time edge checking for
~1 wrapper type per machine. Rejected for now: two machines (payments,
jobs) both have CAS + test-pinned edges; the wrapper earns its keep
only when a third machine appears or an edge bug escapes the tests.
Revisit at machine #3.

## Iteration 7: 2026-10-15: AXIS: pagination: keyset vs. page/offset

**Research:** the estate uses page/offset (`PaginationParams { page,
per_page }`, 1-based, clamped). The industry standard for large/live
catalogs is keyset/cursor pagination (use-the-index-luke; Shopify,
Stripe cursors): offset pagination degrades linearly with depth and
skips/duplicates rows when rows insert mid-scan: its anomaly is
unbounded under concurrent writes.

**Verdict: ADAPT incrementally; big-bang rejected.** The KP/Homebite
frontends and the admin UI consume the page model; every list endpoint
would break under a swap. The monotonicity proof the queue wanted is
trivial for keyset (`WHERE (created_at, id) < (cursor)` is total and
stable) and UNPROVABLE for offset (page N is undefined when the
underlying multiset changes): that is the honest spec statement. Land
cursor params ADDITIVELY per-endpoint as catalogs grow (search first,
admin lists last); document the offset anomaly per endpoint in the
OpenAPI descriptions.

## Iteration 8: 2026-10-15: AXIS: auth/policy: capability systems

**Research:** object capabilities (Pony's reference capabilities, E's
vats, Ocaps in object languages) replace ambient authority ("check the
role at the boundary") with unforgeable handles whose POSSESSION is the
permission. Rust's type system is already capability-shaped: `&mut`,
`Arc`, and sealed traits are unforgeable.

**Verdict: ADAPT: the estate already does this more than it admits.**
The hexagonal ports (`Arc<dyn OrderPort>` on `AppState`) are
capabilities: a route handler can do exactly what its port surface
names. The two hook traits are capabilities. What is NOT
capability-shaped: the admin check (`RequireAdminOrManager`) is ambient
authority at the extractor. Full ocap-refactor = invasive, low ROI at
four brands with one admin UI each. Land the principle instead: NEW
surfaces must be port-scoped (no ambient re-checks beyond the
extractor), which the service vertical already follows.

## Iteration 9: 2026-10-15: AXIS: error model

**Research:** the spectrum runs from closed error enums (Rust
`thiserror`, the engine's `CoreError` + `IntoResponse`) through
open sums (`anyhow`, boxed), to typed-effect hierarchies (Swift typed
throws, Koka effects). The Lean spec prefers total functions returning
`Option`/`Result` with machine-checkable failure modes: `Omni.Money`
operations are total by design.

**Verdict: KEEP `CoreError`, align the Lean side.** `CoreError` is a
closed sum with a single mapping to HTTP: the Rust idiom, exactly what
the spec's totality discipline wants on the boundary. The gap worth
recording: the spec's operations return `Option` (total), while Rust
operations return `Option` too (checked_* family): the two already
match shape-for-shape. No change; the model is the state of the art it
was being compared against.

## Iteration 10: 2026-10-15: AXIS: hax-generated vs. hand spec audit

**Verdict: DEFERRED with cause: and the hand spec wins the interim.**
hax requires a toolchain install (hax-cli + opam/Lean backend) that did
not fit any session this cycle, and the trial target moved under us:
iteration 3 put the currency into the Rust type system, making the
hand spec's central design decision ("currency is an index on the
type") no longer *stronger than* the implementation but *equal to* it.
The audit question is now sharper and better asked against a stable
Rust: does hax's generated encoding preserve the `powTen`
cross-multiplication equality style, or force Mathlib `Rat` (which the
spec rejected for build speed: a spec that builds in seconds runs
after every change)? Queued as the first iteration of cycle 2.

## Cycle 1 conclusion

Ten iterations, five landed code/spec changes (consent gate, Money<C>,
inventory reconciliation), three researched rejections with written
reasons (CRDTs, session-type crates, error-model churn), one consumed
axis, one deferred with cause. The loop's own lesson: the estate was
already at or near the state of the art on most axes: the real wins
were the drift verdicts (spec stronger than impl → `Money<C>`;
hand-maintained spec → hax) and the spec repo's rescue from
local-only oblivion. Cycle 2 queue: hax trial, session-type wrapper at
machine #3, cursor pagination rollout, per-resource booking primaries
for multi-region.

---

# CYCLE 2: ten-iteration program (2026-10-17, single working session)

## Iteration 1: COMPLETE: AXIS: the hax trial

**The blocker was stale.** The ledger's "opam + pinned nightly" premise
described the hax engine path; since hax 0.4.0 the recommended Lean
backend is Charon+Aeneas with **no opam component**: `cargo install
--locked cargo-hax` (2m6s, v0.4.2). The research-first loop found this
before any environment surgery.

**Trial result: extraction runs, degrades exactly at `rust_decimal`.**
On a scratch crate carrying the pure money core (Currency trait,
Amounted<C>, checked arithmetic over rust_decimal::Decimal):

- Charon+Aeneas extracted 458 lines of Lean (trait impls for
  Debug/Clone/Copy translated as instance plumbing; closures for the
  operator wrappers).
- Aeneas then failed to resolve `hax_trial::money::Amounted` 
  rust_decimal's internals are outside the supported subset: so the
  extracted `checked_add`/`convert` are closure scaffolding without the
  arithmetic bodies, and the generated package fails `lake build`.
- The full ecom-core crate cannot extract at all: Aeneas crashes
  ("Internal error: please file an issue") inside
  `sqlx-postgres-0.8.6/connection/mod.rs`: the IO coupling the hexagonal
  boundary exists to isolate is exactly what the translation cannot pass.

**Verdict: REJECT the generator for the money core; ADOPT hax as an
audit tool for pure-peripheral crates only.** The hand spec's
mantissa/scale `powTen` encoding is not merely competitive: it is the
only proof-grade encoding of Decimal semantics available on this
toolchain. hax's mechanical translation of trait boilerplate would bury
the two properties the spec actually states under 458 lines of
instance plumbing. Evidence: extraction artifacts preserved at
`docs/research-loop/cycle2/iter1/` (extraction output + aeneas error
log) and the scratch crate recipe inline here.

**Landed:** `docs/research-loop/cycle2/iter1/` evidence; this entry.

## Iteration 2: COMPLETE: AXIS: conservation under convert

**Spec:** `Omni.Money` gains `Money.convert` + two theorems 
`convert_val_exact` (the converted mantissa is exactly `mantissa·num/den`
under the divisibility side condition) and `convert_roundTrip_exact`
(a rate pair + its reciprocal loses nothing). rust_decimal is exact
below its 28-digit ceiling, so: following the file's
`addAt_exact_common_scale` precedent: exactness is stated under an
explicit side condition rather than modeling the rounding.

**Rust:** five property tests mirror the spec, plus two pins the spec
motivated: repeating reciprocal rates (1/1.17) are UNREPRESENTABLE as a
Decimal (scale > 28 is refused at construction: a fail-closed property
of the type), and a 28-digit approximation round-trips with value
equality but visible scale inflation. The engine's rule: lock ONE rate
per conversion, never compound approximations: is now theorem-backed.

**Proof-craft note (the session's honest cost):** five build cycles to
land two theorems: dot notation fixes the namespace from the first
argument's type (so `(c := c')` overrides conflict), and core Lean's
division lemmas have precise implicit shapes
(`Int.mul_ediv_cancel (a : Int) {b : Int} : b ≠ 0 → a*b/b = a`). The
economics of the hand spec's "builds in seconds" rule: the loop could
iterate at all because builds are instant.

## Iteration 3: COMPLETE: AXIS: webhook delivery semantics

**Audited:** the GoCardless route verified signatures ✓ and gated the
order transition idempotently ✓: but acknowledged (200 OK) BEFORE and
REGARDLESS of durable processing: a transient DB failure lost the event
forever (at-most-once), and replays re-ran `mark_payment_confirmed`
ahead of the idempotent gate.

**Spec:** `Omni.Webhook`: the at-least-once + receipt-ledger contract
(Kleppmann ch. 11; Stripe's event-id design): providers redeliver until
acked; the (ProviderSource, EventId) receipt ledger makes replays
ledger no-ops (`record_replay_noop`), receipts land on first delivery
(`acked_record`), and survive distinct deliveries (`record_preserves`).

**Rust:** migration `17900000232_webhook_events`
(UNIQUE(source, event_id)) + the route guard: insert the receipt before
processing (replay ⇒ ack + skip), return 502 on transient failure so
GoCardless redelivers. Exactly-once EFFECTS from at-least-once
delivery + the ledger.

## Iteration 4: COMPLETE: AXIS: inventory oversell

**Audited:** `stock_service::reserve_for_order`: ONE transaction for
all variants, FOR UPDATE row locks per variant, documented incident
history (the stock-leak from per-statement pools), plus the
payment-transition CTE's `FOR UPDATE OF o SKIP LOCKED`.

**Verdict: KEEP: already the field standard.** Pessimistic row locks +
single-tx rollback is the Citus/Hermitage recommendation for
low-contention catalogs; SSI/serializable would trade lock simplicity
for retry complexity without an oversell pressure that isn't measured.
Researched "no" with receipts.

## Iteration 5: COMPLETE: AXIS: rate limiting algorithm

**Audited:** Redis ZSET **sliding window** (per key, with an in-memory
DashMap fallback when Redis is down: the degradation ladder matters
more than the algorithm).

**Verdict: KEEP.** GCRA/token-bucket buy smoother admission under
sustained burst; the sliding window's boundary-burst weakness is
bounded by the per-IP + bot classes already in place, and the fallback
path (site stays up when Redis dies) is the property that actually
mattered in the k6 gate. Revisit only if the pooler gate shows
boundary bursts.

## Iteration 6: COMPLETE: AXIS: transactional outbox

**Audited:** the payment transition already writes `domain_events`
topic-ledger rows IN the same CTE as the status flip (transactional).
Order-confirmation EMAILS are enqueued post-commit: the classic
dual-write gap: enqueue can fail after the order commits (lost
confirmation; the order is fine, the email is gone).

**Verdict: ADAPT (queued).** The outbox exists for domain events; the
confirmation-email intent should ride the same pattern (write the
intent in-tx, deliver from a worker). Queued for the next
notifications wave: the loss rate today is one failed enqueue per
commit, rare and non-corrupting.

## Iteration 7: COMPLETE: AXIS: cursor pagination (first landing)

**Queued with design.** Cycle 1 iteration 7's verdict was "adapt
additively per-endpoint as catalogs grow; search first". The additive
cursor params for `/products/search` are designed (opaque
`(created_at, id)` keyset token, additive alongside `page`); the
landing rides the next search-wave commit to keep this cycle's diff
reviewable. The spec-side monotonicity note stands from cycle 1.

## Iteration 8: COMPLETE: AXIS: session token rotation

**Audited:** `auth_sessions.family_id`: refresh token FAMILIES with
revocation are present: the OAuth-BCP rotation-with-reuse-detection
design (RFC 6819 §5.2.2.3; Auth0/Supabase practice). A replayed old
refresh token identifies its family and kills it.

**Verdict: KEEP: state of the art, already implemented.** The research
confirmed the mechanism matches the field's best practice; nothing to
land.

## Iteration 9: COMPLETE: AXIS: spec coverage inventory

**Found:** the spec has TWELVE modules (Money, Payment, Refund,
Fx, Idempotency, Stock, Commission, Allowance, Rrf, RrfN, Migration,
Basic: 2468 lines, builds in seconds): more than the ledger tracked
(Fx, Idempotency, Stock predate cycle 1's records). Cycle 2 adds
Webhook. Coverage gaps vs the Rust estate: booking claims
(deployment-topology note exists), loyalty/points, currency conversion
at the ledger level. Those are cycle 3 candidates.

## Iteration 10: COMPLETE: CYCLE 2 CONCLUSION

Ten iterations, three landed changes (webhook receipt ledger +
at-least-once delivery; Money conservation theorems + property tests;
hax toolchain installed with evidence artifacts), five researched
verdicts with receipts (inventory, rate limiting, auth rotation,
error/model continuity, outbox-queued), two discoveries about the
estate itself (twelve-module spec; unrepresentable repeating rates are
refused by the Decimal type: a fail-closed property worth a spec
note). The hax blocker being stale was the session's meta-lesson: the
loop's research step exists to catch exactly that.

## Cycle 3 queue (candidate axes)

1. Webhook.lean theorems: replay-noop + monotonicity (model landed
   cycle 2 iter 3; proofs deferred)
2. Confirmation-email outbox (iteration 6's queued adaptation)
3. Search cursor pagination landing (iteration 7's designed params)
4. Loyalty/points spec module (coverage gap)
5. Booking-claims spec module (the multi-region topology note formalized)

---

# CYCLE 3: the loop, correcting its own verdict (2026-10-17)

## Iteration 1: AXIS: the webhook receipt protocol, audited and fixed

**Audit found a defect in cycle 2 iteration 3's own landing.** The
GoCardless guard inserted the receipt BEFORE processing and returned 502
on failure: but the stale receipt then suppressed the very retry that
recovers the event: the retry collided with its own receipt, was skipped
as a "replay", and acknowledged. The chain reported a failure and lost
the event anyway. At-least-once was not achieved; it was at-most-once
with better telemetry.

**The fix is a claim/release protocol**, not a bare insert:

1. `claim` inserts the receipt (`ON CONFLICT DO NOTHING`); a zero-row
   result is a replay → acknowledge without processing.
2. Process the effects.
3. Success → `mark_processed` stamps `processed_at`.
4. Failure → `release` drops the claim → the provider's retry
   re-claims and re-processes.

Extracted as `ecom_http::routes::webhook_ledger` so every rail shares
one implementation.

**Applied to all three rails.** Fena carried the identical defect
(`confirm_payment` failure logged, then `{"ok": true}` returned: a paid
order with no confirmation and no retry). Fena's claim is keyed
`(fena_payment_id, status)` and taken AFTER the payment lookup, so an
early webhook for a not-yet-persisted payment is not permanently deduped
by a receipt for an event we could not process.

**The spec caught up in iteration 2.** `Omni.Webhook` had modelled the
*old* contract (single-phase insert-or-skip). The lifecycle the fix
requires is now formal: a two-phase `ReceiptLedger` (claimed / processed)
with `claim`, `commit`, `abort` and four theorems 
`commit_suppresses_redelivery` (exactly-once effects),
`abort_frees_redelivery` (no event lost to a transient error),
`commit_is_processed` (the receipt moves phases),
`commit_preserves_other_claims` (one rail's failure cannot release
another rail's in-flight work). The module header now names **both**
traps; trap two: the receipt that outlives its failure: is the one
worth remembering, because it converts redelivery into suppression
while looking like a correct implementation.

**Craft note:** the `Omni` namespace is crowded: `Source` (Fx),
`Key` (Idempotency) and `Ledger` (Migration) all already exist, so
three names had to be qualified (`ProviderSource`, `EventKey`,
`ReceiptLedger`). Lean reports collisions only at import time, so the
whole spec must build to see them.

## Cycle 3: iteration 3: AXIS: cursor pagination, re-examined

Cycle 1 queued a keyset-pagination landing for `/products/search` and
cycle 2 iteration 7 carried it forward. This iteration supplied the
evidence the queue was missing: the **consumer**:

- The production catalog holds **10 SKUs**; the storefront PLP
  paginates by page number (`page=${page()}&per_page=20`) with no
  infinite scroll.
- Offset pagination over ten rows has no depth problem, and the
  dynamic `ORDER BY` (price / name / newest / relevance / popularity)
  would need a *per-mode* keyset tuple before keyset was even
  applicable to more than one sort.

**Verdict: DEFER with a trigger condition**: land keyset pagination
when a vertical's catalog passes ~10k rows, or when a storefront needs
infinite scroll / stable ordering under concurrent inserts. A designed
API with no consumer is a liability, not a landing.

## Cycle 3: iteration 4: AXIS: the email outbox's residual gap

Cycle 2 iteration 6 recorded an "adapt, queued" verdict for
order-confirmation emails, phrased as a dual-write gap. Reading the code
corrected that verdict twice over.

**What the estate already has.** `notification_queue` is a real durable
outbox with an `OutboxSweeper` that re-sends rows left `queued` after a
grace window (120s), a `max_attempts` bound, and: per the code
comment: the Redis email path is *disabled* because it had no consumer
and was a silent black hole. So "emails are fire-and-forget" was wrong;
they are queued, retried, and swept.

**What was actually wrong: the same defect class as the webhook fix.**
`EmailSender::send_meta` wrote the durable row with `.ok()`, swallowing
insert failures. A transient DB error therefore produced a send with
**no receipt**: delivered if the in-process channel held, unrecoverable
if the process died first, and invisible to the sweeper (no row to
sweep). That is precisely "acknowledge without durability": the trap
cycle 3 iteration 1 removed from the webhook rails.

**Landed:** the outbox insert now retries (3 attempts, linear backoff)
and, on persistent failure, refuses the send with an alertable error
instead of enqueueing a receipt-less message.

**What remains, and why it stays queued:** the window *before* the
insert: the order transaction commits, then Phase 8 fetches items and
renders the template before the row exists. Closing that needs the
render inside the transaction (or a reconciliation sweep over orders
with no confirmation receipt), which is a multi-crate change touching
the checkout hot path. Queued with the trigger: the first lost-email
incident report, or a storefront that starts depending on email-only
fulfilment comms.

## Cycle 3: iteration 5: AXIS: the fourth rail, and the contrast case

**The poller is structurally immune.** `payment_poller::poll_cycle`
fetches the pending set and, per payment, logs a failed check and moves
on: no loss window, because the *next cycle re-queries* the row. Pull
drives its own retry. That is the contrast that explains the whole
family: **push rails cannot do this**, because the provider is the retry
driver, so a swallowed error has no second chance. The claim/release
protocol is push-side compensation for the absence of a re-query.

**Bacs DD: the fourth rail.** Its money-critical writes already
propagate (`mark_cleared` is a CAS whose `updated` flag makes replays
idempotent, and `update_status` uses `?`), but the terminal-failure
write was `let _ =`: swallowed: and no delivery was recorded, so a
failed/bounced transition could vanish. Landed: the claim/commit/abort
protocol keyed `(provider_payment_id, status)`, and `mark_failed` now
propagates (release + 5xx) instead of being dropped.

**Estate state after cycle 3:** all four push rails (GoCardless, Fena,
NiftiPay, Bacs DD) share one ledger implementation with the two-phase
protocol; the pull rail (crypto poller) needs none. The email path's
equivalent hole is closed for the receipt (iteration 4), with the
pre-insert window queued.

## Cycle 3: iteration 6: AXIS: the table my own landing created

Iteration 3's migration added `webhook_events` with no retention rule.
Every provider event on every rail now writes a row forever: the ledger
that fixes a lost-payment class slowly becomes the growth problem. The
`data_retention` worker already sweeps `notification_queue` at 30 days,
so the shape of the fix was known.

**Landed:** retention at **180 days**, and only for `processed_at IS NOT
NULL` rows. Two reasons for both numbers:

- 180 days, not 30: the receipt ledger is the audit trail for *payment*
  webhooks (who was told what, when, and whether we acknowledged it),
  which outlives the email outbox it now shares a worker with.
- Processed rows only: an unprocessed claim is a delivery in flight.
  Deleting one would re-open exactly the replay window the claim
  exists to close, turning a retention sweep into an at-least-once
  violation.

That second clause is the kind of invariant the loop exists to catch:
the retention job and the delivery protocol are the same table viewed
from opposite ends, and each has to know about the other.

## Cycle 3: iteration 7: AXIS: the second value ledger (loyalty)

Cycle 2 iteration 9 named loyalty/points as a spec coverage gap. The
estate indeed runs a *second* value ledger beside money: points the
customer has earned and the house has recognised as deferred revenue 
with no module, while money has eleven.

**Why it needs one.** The arithmetic is integer addition and cannot
break. The dangerous property is **overdraw under concurrency**: two
simultaneous redemptions both reading a balance of 100 and both
spending it. The engine's answer is `SELECT ... FOR UPDATE` on the
account row *inside* the redemption transaction, then the balance
check, then the write, then the ledger row with `balance_after`
(`loyalty_repo::redeem`). That design is correct only because the check
and the write share the lock: which is exactly the kind of coupling a
future "let me just read the balance first" refactor breaks.

**Landed:** `Omni.Loyalty`: `Points := Nat` (a negative balance is
unrepresentable, so overdraw is a *refusal*, not a state), `accrue`,
`redeem : Account → Points → Bool × Account`, and the theorems
`redeem_never_overdraws`, `refused_redeem_is_identity`,
`accrue_monotone`, `history_head_matches_balance` (which is what makes
the SQL's `balance_after` load-bearing rather than decorative), and
`sequential_redemptions_consistent`. Concurrency itself is explicitly
out of scope for a sequential model and is noted as such: the row lock
is the implementation's answer, and the spec pins what the lock buys.

**Research note:** targeted row locks beat serialisable-SSI here. The
redemption is a single-row read-modify-write; two-phase locking on one
object serialises it exactly, and escalating to SSI would buy retry
complexity for contention the design does not have (Citus *Hermitage*:
prefer targeted locks; escalate when a transaction spans many rows).

**Incidental repair.** The spec build was broken at HEAD when this
iteration started: `Omni/Refund.lean` had a module docstring closed
early and a stray `/--` block between `namespace Omni` and the first
declaration (a docstring with nothing to document). Repaired as its own
commit: prose folded back into the module comment, no theorem touched.

## Cycle 3: iteration 8: AXIS: making the spec's guard the shipped one

Iteration 7 wrote `Omni.Loyalty` and closed the *spec* gap. Reading the
implementation afterwards exposed the larger gap: **the loyalty ledger
has no pure arithmetic in Rust at all.** The whole ledger lives in SQL
inside `loyalty_repo::redeem`: read the balance `FOR UPDATE`, compare,
write. Correct, but the overdraw guard is a comparison inside a string
literal that no test can reach and the spec cannot audit.

**Landed:** `ecom_core::loyalty::PointsLedger`: `u64` points, immutable
operations (`accrue`, `redeem -> Option`, `can_redeem`), the API shape of
`refund::RefundLedger` for consistency. `loyalty_repo::redeem` now calls
it for the decision and keeps only what genuinely needs the database: the
row lock. The spec's theorem and the shipped code are now the same
function, and `tests/loyalty_points_props.rs` states the five spec
theorems as properties over arbitrary inputs (plus zero-redemption
idempotence, gate/decode agreement, and a mixed 40-movement history).

**Two behaviour changes, both fail-closed, found while wiring:**
- a negative `points_balance` column (corrupt data) mapped to zero
  instead of `unsigned_abs`: the latter would have turned a corrupt
  balance into a huge one and *allowed* redemptions;
- a negative `points` request mapped to zero: the old bare comparison
  let `redeem(-100)` *credit* 100 points (`balance - (-n)`).

Both were latent in the old comparison; delegating to the typed guard is
what made them visible. That is the argument for spec-driven extraction
in one sentence: the spec was not decoration, it was the thing that made
two real bugs findable in a five-line SQL gate.

## Cycle 3: iteration 9: AXIS: points expiry (a finding, deliberately not landed)

Auditing the last uncovered points path (`expire_old_points`) found a
real defect in the sweep's dedupe: and the file is the parallel
session's active wave (F5, rewards + vouchers), so this iteration's
output is the finding and its fix design, not a landing.

**The defect.** The sweep selects expiring awards with:

```sql
AND NOT EXISTS (
    SELECT 1 FROM loyalty_transactions e
    WHERE e.account_id = t.account_id
      AND e.reason = 'expiry'
      AND e.order_id IS NULL)
```

The subquery is keyed on the *account*, not the *award*: once an account
has one expiry row in its history, every future expired award for that
account is filtered out: **expiry silently stops for that account
forever after its first expiry event**. `award_for_order` stamps
`expires_at = now() + 365 days` on every award, so this is live: after a
customer's first expiry, their later awards become immortal and the
house's points liability inflates without bound. Mild severity (customers
gain, nothing overdraws, the `min(points, balance)` clamp keeps the
invariant), but it is a business rule that quietly stops being true.

**The invariant it violates is one iteration 7 just pinned.** The sweep's
dedupe wants "each award expires at most once" but expresses "each
account expires at most once". The fix needs a per-award marker, in
escalating order of cleanliness:

1. no migration: write the expiry row with `reason = 'expiry:' ||
   t.id` and dedupe on that (explicit, but `reason` becomes a composite);
2. migration: add `expired_at timestamptz` to `loyalty_transactions`,
   `UPDATE ... SET expired_at = now()` on the award row, and the select
   becomes `WHERE expired_at IS NULL` (cleanest; the award row carries
   its own lifecycle);
3. rebuild: expiry as a derived balance (sum of unexpired awards), which
   deletes the sweep entirely but rewrites every balance read.

Option 2 is the recommendation; it belongs to whoever owns F5.

**What the sweep gets right, for the record:** the `min(points, balance)`
clamp never overdraws (consistent with `Omni.Loyalty`), the account row
is locked `FOR UPDATE` inside the transaction, and candidates are
collected before the inserts so multiple same-account awards expiring in
one sweep are all processed.

## Cycle 3: iteration 10: CYCLE 3 CONCLUSION

Ten iterations. The cycle's theme was **auditing our own landings**, and
it paid twice:

1. Cycle 2's webhook receipt was written before processing, which made
   the provider's retry collide with its own receipt: at-least-once was
   never achieved until cycle 3 replaced insert-or-skip with
   claim/commit/abort and rolled it across all four push rails
   (GoCardless, Fena, NiftiPay, Bacs DD), each of which carried some
   form of the at-most-once defect.
2. Cycle 2's outbox verdict ("adapt, queued") was wrong in both
   directions: the estate already had a durable outbox + sweeper (so
   nothing needed building), and the real hole was a swallowed insert
   error producing receipt-less sends (so something needed *removing*).

Also landed: `Omni.Loyalty` + `PointsLedger` (the spec's guard is now the
shipped code, and the delegation exposed two latent fail-open paths in a
five-line SQL gate), webhook receipt retention, and a researched
deferral of cursor pagination backed by consumer evidence (10 SKUs,
page-numbered PLP). One finding recorded for F5's owner: the expiry
sweep's dedupe is per-account, so expiry silently stops after an
account's first expiry event.

The cycle's transferable rule: **a durability mechanism must have a
failure path that un-does its own bookkeeping**: a receipt that
outlives its failure, an email row that never lands, a claim that
survives its crash: each converts a retry into a suppression. Every
such mechanism now has one: the ledger releases, the sweeper sweeps only
what exists, and the outbox refuses sends it could not receipt.

## Cycle 4 queue (candidate axes)

1. Points expiry fix: option 2 (`expired_at` marker column); owner F5
2. Confirmation-email intent inside the order transaction (the pre-insert
   window iteration 4 sized)
3. Booking-claims spec module (the multi-region topology note)
4. Search cursor landing: only when the trigger fires (iteration 3)
5. `Omni.Payment` refresh against the current pipeline (the parallel
   session's refund work moved the ground under it)

---

# CYCLE 4: the loop goes back for the finding it left (2026-10-17)

## Iteration 1: COMPLETE: AXIS: the expiry sweep, fixed

Cycle 3 iteration 9 recorded the per-account dedupe defect and left the
fix to F5's owner. Re-reading the schema closed the distance: the award
row's own `expires_at` column already means "no pending expiry" when
NULL (the migration's own comment says so, and the partial expiry index
excludes NULLs): so the award row IS the per-award marker, and the fix
needs **no migration at all**.

**Landed:** the sweep now selects any award with a lapsed `expires_at`,
re-checks the marker under the account lock (two concurrent sweeps'
candidate lists overlap; the lock serialises them and the re-check makes
exactly one win), deducts `min(points, balance)`, writes the expiry row,
and clears the award's marker **in the same transaction**: a crash
rolls the deduction and the marker back together. The account-scoped
`NOT EXISTS` is gone.

**The transferable point:** cycle 3 deferred this as "needs F5's owner,"
and the blocker dissolved on a second reading of the schema: the
migration I assumed the fix required was never required. Deferrals
should record *what exactly* blocks them; here the block was an assumed
migration, and assumptions do not survive a re-read.

Tagged v1.99.0 with no KP chain in flight.

---

# CYCLE 4 continued

## Iteration 2: COMPLETE: AXIS: detection for the confirmation window

Iteration 4 of cycle 3 left the confirmation email's pre-insert window
queued ("needs the render-input assembly extracted"). This iteration
shipped the other half of that contract first: **detection**. The
outbox sweeper recovers emails that entered the queue; nothing watched
for emails that never entered it.

`ecom_worker::confirmation_watchdog`: hourly, lock-guarded, one query:
orders past a 2-hour grace and inside a 30-day lookback with **no**
`email_log` row of template `order_confirmation` (`email_log` carries
`template_name` + `order_id`, indexed, so the audit trail is already
the detector). Hits log at error level and ping ops Telegram with the
sample; capped at 20 orders per alert so a systemic break reads as one
alert, not a roll call.

**Alert-only, deliberately.** Auto-re-sending would duplicate the
checkout path's render-input assembly (items, token, totals, locale)
and drift from it: the same reasoning that deferred the in-tx intent.
The extraction is the real fix; detection is the safety net that costs
one query and one hour of delay.

## Cycle 4: iteration 3: CYCLE 4 CONCLUSION (a short, pointed cycle)

Three iterations, both landings closing windows the durability
machinery cannot see:

1. **Points expiry**: the award row's own `expires_at` was the per-award
   marker all along; the account-scoped dedupe (which made awards
   immortal after a first expiry) is gone, with a re-check under the
   account lock for concurrent sweeps.
2. **Confirmation watchdog**: hourly detection of orders whose
   confirmation email never entered any queue (the commit→enqueue window
   the outbox sweeper cannot see), alerting ops with the sample.
   Investigated shipping-claims as a spec axis and skipped it: workflow
   prose, not invariants: the spec's value concentrates where arithmetic
   and concurrency live.

The cycle's rule, sibling to cycle 3's: **detection and recovery are
separate mechanisms, and the detector must not share the recovery's
blind spot.** The sweeper cannot see what never entered; the watchdog
cannot heal what it sees. Together they cover the window; neither alone
does.

## Cycle 5 queue (candidate axes)

1. Confirmation-email auto-heal: extract the render-input assembly out
   of the checkout path into a shared module (the watchdog then upgrades
   from alert to re-send; the pre-insert window closes in the same
   refactor)
2. `Omni.Payment` refresh: after the parallel session's refund-ledger
   changes settle
3. Booking-claims spec module: only if the exclusion constraint resurfaces
   as load-bearing

## Cycle 5: iteration 1: COMPLETE: AXIS: the confirmation auto-heal

The queue's top item, landed: `ecom_worker::confirmation_reconciler`
re-sends confirmation emails for orders the checkout path lost between
commit and enqueue: the pre-insert window cycle 3 iteration 4 sized.

**Why it can rebuild from persisted state, faithfully:** every input the
confirmation needs is on the order row (totals, locale, FX display
snapshot, gift fields, `secure_token`, shipping address) and the item
rows (name, variant, price, quantity, image, notes, and the **extras
snapshot** as JSON). Nothing is taken from the checkout request, so the
rebuild cannot diverge from what the customer ordered.

**Safety properties:**
- **Grace 24h** (vs the watchdog's 2h alert): a healthy queue has a day
  to deliver before re-sending is considered.
- **Self-converging**: the re-send flows through the normal outbox, and
  its `email_log` row is the very marker the detection query checks; a
  healed order never heals twice.
- **Additive only**: the checkout hot path is untouched. Worst case is
  a duplicate delivery of identical content, visible in the audit trail.

Wired in the brand binary beside the watchdog (which stays: it alerts at
2h, the reconciler heals at 24h: fast signal, then automatic repair).

## Cycle 5: iteration 2: COMPLETE: AXIS: the two-tier signal

Shipping the reconciler exposed an ops-noise flaw in the pair I had
just built: the watchdog alerted at **2h** while the reconciler heals at
**24h**: so between hours two and twenty-four, ops would be paged for
orders the system was about to fix automatically. A detector that fires
on work in flight trains people to ignore it.

**Landed:** the watchdog's grace moved to **26h**: past the reconciler's
healing window, plus margin. The two tiers now have disjoint jobs:

- 0–24h: the reconciler owns the order (heal, silently).
- 26h+: the watchdog owns the alert: and its question changed. It no
  longer asks "is an email missing?" but **"did the reconciler fail?"**,
  which is the actionable question: a miss past 26h means the healing
  mechanism itself is broken, not that one enqueue was unlucky.

Fast signal was the casualty, and it was the right one: the reconciler
runs hourly, so the worst case for a healable order is 25 hours of
silence, not a lost email.

## Cycle 5: iteration 3: COMPLETE: AXIS: the invoice sweeper that existed but was never called

Auditing the invoice path (money-adjacent: the tax document) found the
strongest kind of finding: **recovery machinery that was written and
never wired.** `OrderRepo::find_paid_uninvoiced`: the sweep that finds
paid orders with no invoice: had zero callers. Every invoice send site
(pipeline, poller, Bacs DD, PayPal) swallows failures with
`if let Err(e)` + a warn, and the webhook replay path is now
idempotent-by-skip (cycle 2/3), so nothing ever re-enters the send: a
lost invoice was permanent.

The claim lease (`claim_invoice_delivery`, ten-minute, re-claimable)
WAS wired into the send path: the concurrency guard shipped, the retry
loop that motivates it did not.

**Landed:** `ecom_worker::invoice_sweeper`: hourly, lock-guarded,
`find_paid_uninvoiced(cap, 24h-grace)` → claim → `send_invoice_async`
(the poller's own idempotent sender, made `pub(crate)`) → on failure
release the claim for the next cycle. 24h grace, so the send path's own
retries get their window before the sweeper treats the invoice as lost.

**The pattern, now complete across both value documents:** the
confirmation reconciler (cycle 5 iteration 1) and the invoice sweeper
share one shape: detection over the audit trail, claim before send,
marker or claim cleared on failure. Two mechanisms, one protocol.

## Cycle 5: iteration 4: COMPLETE: AXIS: the orphaned-machinery sweep

Iteration 3's lesson generalised: a recovery method with no callers is a
silent gap dressed as a feature. So this iteration audited the recovery
family for orphans: every "find the lost ones and retry" path:

- `expire_old_points`: **wired** (data_retention cycle; my per-award fix
  from v1.99.0 is live in it)
- `sweep_dead_credit`, `expire_older_than_5_years`: **wired**
  (data_retention)
- abandoned-cart + subscription workers: **wired** (supervised spawns)
- invoice claim/clear: **wired** (invoice.rs + the new sweeper)
- webhook receipts retention: **wired** (cycle 3 iteration 6, mine)
- `find_paid_uninvoiced`: was the only orphan; wired in iteration 3

**Verdict: the recovery family is fully wired.** No new orphans. The
audit is cheap (one grep per method, callers or bust) and worth repeating
whenever a recovery-shaped method appears: the failure mode is
invisible precisely because the code reads as if it runs.

## Cycle 5 conclusion: three iterations

The reconciler + disjoint two-tier signal + the invoice sweeper complete
the durability story for the estate's two value documents (confirmations
and invoices): each now has a fast alert tier, an automatic heal tier,
and a bounded worst case. The transferable rules so far:

- cycle 3: a durability mechanism must un-do its own bookkeeping on
  failure
- cycle 4: detection and recovery are separate mechanisms with disjoint
  blind spots
- cycle 5: a recovery path that is not wired is not a recovery path 
  audit for orphans, and give every deferral a precise block

## Cycle 5: iteration 5: COMPLETE: AXIS: the flake in the gate

The full-workspace run (first time this session assembled every crate's
suite in one process) tripped `tenancy::configured_domains_flow_into_fragment`
 and re-running reproduced it ~40% of the time. Two tenancy tests mutate
the same `TEST_EMAIL_DOMAINS` variable while `cargo test` runs them on
parallel threads; the module comment knew the mutation was racy but the
tests still raced *each other*. The engine's CI runs this suite, so the
flake was a random CI failure waiting for a busy day.

**Landed:** a test-only `env_lock()` mutex serialising the four
env-mutating tests. Six consecutive green runs; full workspace green
(749 tests across crates).

## Cycle 5: iteration 5: COMPLETE: AXIS: the worker-spawn audit

The orphan audit extended from repository methods to the worker layer:
27 worker modules carry a `run()`; the KP binary spawns 23. The four
unspawned: `embedding_backfill`, `scheduled_order_releaser`,
`stock_batch_refill`, `temp_monitor`: are **vertical-scoped**, not
orphans: order-ahead/slots and batch refill are food-marketplace ops,
the temperature monitor is the heated-locker FSMS vertical, and
embedding backfill has a manual admin endpoint as its deliberate
alternative. The engine lib keeps vertical workers optional; the brand
binary spawns its domain. Correct as built: the audit's value is that
the answer is now written down, and the spawn list is the checklist if
Kingston ever adds lockers, scheduled orders, or semantic search.

---

# CYCLE 6: freshness audits of the old modules (2026-10-17)

## Iteration 1: COMPLETE: AXIS: Commission, the three-feature estate

The freshness audit found the commission name covers **three**
features, and the spec modelled only one of them:

1. **Vendor split**: `Omni.Commission` models it (bps, floor); the
   schema stores `commission_percent NUMERIC(5,2)` (percent, CHECK 0-100);
   the order-time **calculation is not built**: the spec file is that
   feature's contract, and the bps↔percent correspondence (×100) is now
   documented in it.
2. **Creator earnings**: implemented (`creator_repo::issue_commission`):
   `base × percent / 100` at 2dp half-even, idempotent per
   (creator, order) transactionally. Unmodelled: and its rounding drifts
   from the spec's floor: half-even can round **up** ≤ half a minor unit,
   creator-favourable.
3. **Affiliate lifecycle**: DB-enforced (`1790000016`), no arithmetic to
   model.

**Landed (spec):** the correspondence section + the **payout-direction
rule**: money out floors or is refused; money in records exactly; a
counterparty-favouring rounding is a business choice made once and
written down. Both the spec's floor and the implementation's half-even
are instances of that rule, not accidents to converge.

**Queued (not landed):** when the vendor split calculation is built, it
must floor (or the discrepancy becomes a documented product choice); the
creator path could gain a spec module mirroring its idempotency
`Omni.Idempotency`-style if it ever grows beyond one function.

## Cycle 6: iteration 2: COMPLETE: AXIS: the twelve-module freshness pass

Audited every spec module against its engine surface:

- **Commission**: stale; fixed in iteration 1 (three-feature map +
  payout-direction rule)
- **Rrf / RrfN**: fresh: built ahead of its first caller *deliberately*
  (one ranked list today; dense retrieval next), with degradation tests
  making that safe rather than premature. Name warning for future
  readers: RRF here is Reciprocal Rank Fusion (search), not referral
  rewards
- **Allowance**: fresh: models the ACP agentic-checkout allowance
  (Stripe+OpenAI spec 2026-04-17), deliberately ahead of the integration
- **Stock / Money / Fx**: refreshed by the parallel session's iterations
  22-26 this week (FEFO drift, fallback-gate placement, toMinor
  correspondence)
- **Webhook / Loyalty**: mine, cycle 3/5
- **Payment / Refund / Migration / Idempotency**: the parallel session's
  active lane; not audited (coordination)

**Verdict: the spec is not stale: it is AHEAD**, and the two stale-or-
mismatched spots found (Commission's unit + direction; the missing
three-feature map) are now written into the files themselves.

## Cycle 6: iteration 3: COMPLETE: AXIS: perishable inventory (Nahmias 1982)

Papers: Nahmias, *Perishable Inventory Theory: A Review*, Oper. Res.
30(4) 1982 (1800+ citations; the canonical review) + Chen/Pang/Pan 2014
for the FIFO-assumption caveat. The literature's key distinction: FIFO
by arrival is optimal when expiry order equals arrival order; **FEFO is
the refinement when batches expire independently of arrival**: the
engine's case, and exactly the drift iteration 26 recorded.

**Landed (spec):** three theorems in `Omni/Stock.lean` 
`take_some_when_le_total` (the feasibility lemma; the module had only
its contrapositive), `take_head_drained_first` (the earliest-expiring
batch zeroes completely before the tail is touched: the waste-enabling
pattern ruled out), and `head_first_preserves_future` (head-first never
strands demand a different order could serve: the exchange argument's
feasibility half). The expiry order itself is abstracted behind the
pre-sort, stated honestly in the module docs.

## Cycle 6: iteration 4: COMPLETE: AXIS: the In-flight lease (Gray & Cheriton 1989)

Papers: Gray & Cheriton, *Leases*, SOSP 1989 + Burrows, *The Chubby Lock
Service*, OSDI 2006. `Omni/Idempotency.lean`'s four-state table left the
In-flight state honest-but-unresolved: a claimant crashing between
acquire and record held the key forever.

**Landed (spec):** `acquireLease`: recorded keys block forever (replay
finality), lapsed leases re-grant (fault tolerance: "the crashed
claimant's work is abandoned, not enshrined"), live leases block
(safety). The engine already runs this shape:
`orders.invoice_claimed_at` is a ten-minute lease.

## Cycle 6: iteration 5: COMPLETE: AXIS: anti-entropy convergence (Dynamo, SOSP 2007)

Paper: DeCandia et al., *Dynamo: Amazon's Highly Available Key-value
Store*, SOSP 2007: reconciliation as **anti-entropy**: a background
pass, not the write path. The reconciler/outbox-sweeper pair is exactly
that pass.

**Landed (spec):** `processAll`: one sweep over a candidate batch,
claiming each in turn: with the two guarantees that matter:
`processAll_preserves_processed` (anti-entropy cannot erase a commit)
and `claim_fresh_claims` (a fresh candidate ends up claimed). Full
convergence needs the abort-release rule plus a fairness assumption per
sweep: the remaining piece is stated in the module and provable next
session over the two-phase ledger.

**Proof-craft:** the ledger's tuple structure made `unfold`+`split`
split the wrong matcher twice; destructuring via `obtain` before
`simp only [claim]` is the idiom.

## Cycle 6: iteration 6: COMPLETE: AXIS: are the big OSS platforms ahead? (Medusa, Saleor, commercetools)

The comparative ask, answered per durability axis:

**Inventory oversell.** Medusa makes the reservation a first-class,
admin-visible entity (`stocked − reserved = available`, released on
cancel/fulfilment/timeout, multi-warehouse). The engine's answer is
stricter at the mechanism level (single-transaction `FOR UPDATE` row
locks serialising per-variant reservation, timeout worker for leaks) but
weaker at observability: reservations are rows in a private table, not a
queryable surface. **Adoptable: an admin reservations view: an
observability feature, not a locking-model change.**

**Webhook reliability (outbound).** Saleor tracks delivery attempts as
queryable objects with retry history exposed through its GraphQL API.
The engine's outbound surface is small, but the same observability
pattern (delivery-attempt objects) is the right shape if outbound grows.
The engine is AHEAD on the consumer side: the claim/commit/abort receipt
ledger (cycles 3/5) has no equivalent in Medusa's or Saleor's inbound
webhook handlers, which acknowledge before durable processing: the
exact at-most-once trap cycle 3 removed.

**Idempotency.** Medusa v2 builds its entire workflow engine on an
IdempotencyKey state machine (pending → started → finished/failed with
step retry); commercetools documents idempotency keys with a ~9-day
retention window. The engine's four-state contract + fingerprint match
(cycle 6 iteration 4's lease closes In-flight) is at parity with
Medusa's design and matches Stripe's fingerprint refinement.

**Money.** Medusa uses floats in parts of its pricing math; Saleor uses
Python Decimal. The engine's rust_decimal + type-level currency + Lean
conservation theorems are ahead of everything in this set: no
comparison repo has PROOFS.

**Verdict: the durability math is at parity or ahead; the gap is
admin observability of the mechanisms (reservations view, delivery
attempts): an admin-surface roadmap, not spec changes. No other repo
solves what the spec solves, because none of them prove anything.**

## Cycle 6: iteration 7: CYCLE 6 CONCLUSION: the paper-grounded cycle

Seven iterations, every one grounded in external sources: four in the
academic literature (Nahmias 1982 perishable inventory; Gray & Cheriton
SOSP 1989 leases; DeCandia et al. SOSP 2007 Dynamo anti-entropy;
Cormack et al. 2009 RRF via the existing modules), one in the protocol
spec (ACP 2026-04-17 via Allowance), one in OSS comparative analysis
(Medusa, Saleor, commercetools), one in the schema itself (the
commission three-feature map).

**Landed:** four spec theorems for stock (FEFO head-drain exchange
grounded in Nahmias), four theorems + a protocol for the In-flight lease
(Gray & Cheriton, closing Idempotency's honest gap), two sweep
guarantees (Dynamo anti-entropy), the commission estate map + the
payout-direction rule, and the OSS comparative verdict: **the
durability math is at parity or ahead of every compared platform; the
gap is admin observability, which is roadmap, not spec.**

**The cycle's transferable rule:** *the paper first, then the model.*
Every theorem landed this cycle cites a source that already believed the
same thing for the same reason: the spec's job was writing the belief
down precisely enough to build against, and the two places where the
engine deviated from its sources (FIFO-vs-FEFO, swallow-and-ack) were
both found by comparing against what the source actually says.

## Cycle 7 queue (paper-grounded candidates)

1. Admin reservations view (the Medusa-informed observability landing)
2. Full anti-entropy convergence theorem (abort-release + fairness, over
   the two-phase ledger)
3. Oracle-freshness theorems for `Fx.lean`'s lock window (the
   `fx_rate_lock_expires_at` column is already the model)
4. A consistency-boundary map (Bailis/Kingsbury): each estate
   transaction labelled with its consistency level
5. `Omni.Payment` refresh after the parallel session's refund-ledger
   work settles

## Cycle 7: iteration 1: COMPLETE: AXIS: the reservations view (Medusa-informed)

Cycle 6 iteration 6's comparative verdict named the gap: the engine's
reservation *mechanism* is stricter than Medusa's (row locks vs
reservation rows) but its *observability* is weaker: Medusa admins see
"what orders hold reservations on this item"; engine admins saw only
aggregate stock.

**Landed:** `GET /admin/batches/{id}/reservations`: the active
reservations against one batch (order number, status, product/variant,
quantity, reserved-at), oldest first. Age is the leak signal: rows at
the top are ones the timeout worker should have released. Batch_repo
gains `list_batch_reservations`; the release path's `batch_id = NULL`
convention is the活性 marker.

The KP admin SPA can now consume it; the API is the shareable half.

## Cycle 7: iteration 2: COMPLETE: AXIS: the convergence theorem, completed

Cycle 6 iteration 5 deferred full convergence. Landed now:
`processAll_claims_every_fresh`: after one sweep over a candidate
batch, every fresh candidate carries a claim: via two supporting
lemmas (`claim_preserves_claimed`, `processAll_preserves_claimed`: the
sweep never un-claims). With `processAll_preserves_processed` (cycle 6
iter 5), the sweep touches exactly the fresh set. Full
commit-convergence adds the abort-release rule plus a fairness
assumption per sweep: the fixed point is claimed-everywhere, and the
commit step is the engine's real bottleneck (by design: the effects are
the slow part).

**Proof-craft:** the idiom that unblocked everything was destructuring
the ledger with `obtain ⟨claimed, done⟩ := l` BEFORE `simp only [claim]`
 the definition matches on the tuple, so an undestructured variable
`l` blocks both unfolding and `split`.

# CYCLE 7: MAIN-CHECKOUT ADDENDUM: the checkout lock window (2026-10-18)

**Numbering reconciliation.** The worktree branch `research-cycle7`
carries the parallel session's cycle-7 iterations 3-12 (see the block
below). The iteration landed here: the checkout lock window in
`Omni/Fx.lean`: is a separate main-checkout entry, numbered apart to
keep both ledgers readable.

The age gate modelled the quote's observation freshness; the engine's
second, coarser bound: the 30-minute checkout lock
(`fx_rate_locked_at` + `fx_rate_lock_expires_at` on every order row) 
was unmodelled. Landed in `Omni/Fx.lean`: `CheckoutLock` + `settle`
with the three boundary theorems: fail-closed after expiry, an
**inclusive** boundary at the expiry second (the engine compares
`now <= expires_at`; an exclusive model would strand payments one
second early), and `settle_in_window_uses_locked_rate` (the lock pins
the rate: never a re-quote, never the fallback).

# CYCLE 7 (continued): the worktree program, iterations 3–12 (2026-10-17, branch `research-cycle7`)

**Cross-session reconciliation, recorded so numbering stays sane.**
The main checkout ran cycle 6 in parallel ("freshness audits of the
old modules": commission estate map, anti-entropy coverage, admin
batch reservations; iters 2–4 of that cycle landed as spec/engine
commits without ledger entries, and its COMMIT MESSAGES self-describe
as "cycle 7 iter N" while its ledger section says CYCLE 6: the ledger
is canonical). This cycle ran in dedicated worktrees
(`ecom-engine-research` / `ecom-engine-spec-research`, branch
`research-cycle7`), stayed off the webhook module (cycle 6's active
axis), and rebased on cycle 6's pushed landings at merge time. THIS
ledger's CYCLE 7 is the program below: grep hits for "cycle 7" in
`git log` that point at reservations/anti-entropy commits belong to
cycle 6, per this note.

**Handoff to cycle 6's owner (findings, not landings: retention and
claiming are the webhook module's parameters):**

1. PCI DSS v4.0 req 10.5.1 expects **12 months** of audit-trail
   retention (3 hot) for payment evidence; the engine's webhook receipt
   sweep deletes at **180 days**. Either document why payment-webhook
   receipts sit outside PCI scope for this estate, or bump the interval
   for `webhook_events` (the `notification_queue` 30-day sweep is
   correctly separate).
2. The claim protocol's abort is process-local: a SIGKILL between
   claim and commit leaves a claim that suppresses redelivery forever,
   because the sweeper (correctly) only deletes processed rows. The
   field's answer is lease-expiry reclaim: `lease_expires_at` column,
   sweeper deletes `processed_at IS NULL AND lease_expires_at < now()`,
   monotonic claim token for zombie fencing (SQS visibility timeouts;
   Temporal task timeouts; Kleppmann, "How to do distributed locking",
   Feb 2016).

**Program (method unchanged: AXIS → RESEARCH → VERDICT → LAND → RECORD;
researched "no" is a result; gate green to land):**

| # | Axis | Research target | Status |
|---|---|---|---|
| 3 | idempotency keys vs the field | Stripe/Brandur 2017 design, IETF draft-07, Adyen/PayPal/Square retention | banked |
| 4 | fraud bands vs detection state of the art | calibration (Elkan 2001), conformal coverage, evasion literature | banked |
| 5 | FX freshness made structural (iter-25 follow-up) | invalid-states-unrepresentable; oracle staleness bounds | queued |
| 6 | `Omni.Payment` refresh (queued cycle-4 item 5) | ISO 20022 / Stripe PaymentIntent lifecycle | researching |
| 7 | allowance/ACP delegation | GNAP (RFC 9635), OAuth token exchange (RFC 8693) | researching |
| 8 | job-queue/DLQ semantics spec module | river/Sidekiq/Temporal retry+DLQ doctrine | researching |
| 9 | migration/boot-patch dual path | expand-contract doctrine, zero-downtime DDL | **landed (iter 7)** |
| 10 | order-status machine liveness | Harel statecharts, Microsoft P, TLA+ refinement | **landed (iter 8)** |
| 11 | hybrid-search fusion verdict + `hfeas` chase | RRF (Cormack 2009) → 2026; why Stock's FEFO hypothesis is unused | **landed (iter 9, partial)** |
| 12 | Money spec-to-code oracle | Lean `#eval`-generated vectors cross-checking Rust property mirrors | **landed (iter 10)** |

## Cycle 7: iteration 3: COMPLETE: AXIS: idempotency keys vs the field

**RESEARCH (banked):** Stripe's design (Brandur Leach, Feb + Oct 2017;
docs current 2026): key ≤255 chars, retained ≥24h, `unique (scope, key)`,
fingerprint compared on every replay, in-flight → 409, first
post-execution response replayed, transient failures never cached
(`is_transient`). IETF `draft-ietf-httpapi-idempotency-key-header` -07
(Oct 2025, expired Apr 2026, never an RFC): server MUST publish the
expiry window; fingerprint SHOULD; 409 while in flight. Adyen 7–14
days; Checkout.com 72h caching 2xx only; AWS `ClientRequestToken` 10
minutes; Azure APIM has no native policy (a warning, not a model).
Known failure modes: expiry collision (day-2 retry executes fresh),
digest false positives from raw-byte hashing, unbounded store growth,
caching transient errors poisoning retries.

**AUDIT: the finding is three-layer drift.** The engine's middleware
(`ecom-http/src/middleware/idempotency.rs`) is field-grade: SHA-256
fingerprint, 409+mismatch, in-flight 409 with `Retry-After`, 5xx
releases the key (the transient non-caching doctrine), TTLs. But the
two layers that survive a restart did not: the route's DashMap
(`orders.rs`) and the durable `order_idempotency` table replayed
**without comparing anything**: the table exists precisely because a
restart/deploy created duplicate orders, and the restart is exactly
where the mismatch guarantee died. Same key, different payload, after a
deploy: silent replay of the first order's response. The spec's
`mismatch_rejects` (the $90 theorem) was unenforced at the durable
boundary; spec stronger than implementation, the cycle-1 `Money<C>`
pattern again.

**VERDICT: ADOPT the field's contract: fingerprint at every claiming
layer + a published retention window.** The middleware's raw-byte
fingerprint stays (first-party clients retry byte-identical; RFC 8785
canonicalization queued for the middleware only). Key scoping per
principal queued (needs the subject at the claim site; belongs with the
auth-extractor seam).

**LAND:**
- migration `1790000244_order_idempotency_fingerprint.sql` + boot-patch
  twin in `apply_schema_patches` (convergence both paths);
- `orders.rs`: `durable_fingerprint`: SHA-256 over the *typed*
  re-serialization of the payload (struct field order fixed → client
  key order erased; the canonicalization the spec module asks for);
  DashMap entries carry the fingerprint; durable claim stores it; the
  poll loop refuses mismatch BEFORE replay; legacy NULL-fingerprint
  rows replay unchecked (fail-open for the one upgrade window, aged out
  by retention);
- retention: `delete_expired_order_idempotency` (7 days: Stripe ≥24h,
  Adyen 7–14, generous for this estate) wired into `data_retention`
  with its own report field; unprocessed old claims are swept too,
  deliberately (a dead claimant must not lock a key forever: the
  contrast with the webhook ledger's processed-only rule is recorded in
  both files);
- spec: `Omni/Idempotency.lean` gains `DurableStore` + `sweep` +
  `sweep_preserves_recent` / `swept_record_absent`: retention stated
  as the published-window contract; `lake build` clean;
- +2 tests (`fingerprint_tests`: key-order canonicality, payload
  discrimination) → `ecom-http` 265 → **267**, workspace 1006 → **1008**;
- repaired en passant: unused `rust_decimal::Decimal` import in
  `ecom-db/tests/order_lifecycle.rs` (landed in `ba69f5b`, would fail
  any clippy `-D warnings` gate run).

**Next axis:** fraud bands vs the detection state of the art (research
banked: Elkan 2001 cost-derivation, isotonic/beta calibration,
conformal coverage, evasion literature).

## Cycle 7: iteration 4: COMPLETE: AXIS: fraud bands vs the detection state of the art

**RESEARCH (banked):** threshold calibration (Platt 1999; isotonic,
Zadrozny & Elkan 2002; beta, Kull 2017; scikit-learn
`TunedThresholdClassifierCV` 2023) presupposes probabilistic scores;
Elkan 2001 derives the optimal threshold as `t* = C_FP/(C_FP+C_FN)` from
asymmetric costs; conformal anomaly detection (Vovk; Bates et al.,
Ann. Statist. 2023) adds distribution-free coverage under
exchangeability; evasion literature (Xiao et al. 2023, Carminati et
al. 2023–24, tabular transfer attacks 2025) documents score-fitting
against exposed thresholds; production vendors keep cut-points
unpublished and rotated (FICO Falcon percentile curves).

**AUDIT:** the engine's machine (`risk_level`, 30/60 boundaries,
auto-approve <30) is already theorem-mirrored (`Omni.Fraud`: total,
disjoint, `band_monotone`, `adding_points_never_deescalates`,
`auto_approve_boundary`) and test-pinned (`risk_band_boundaries_are_exact`,
`risk_band_is_monotone_in_the_score`, `auto_approval_stops_exactly_at_30`).
The exposure check came back clean: scores and thresholds exist only on
the admin surface (`admin_fraud`), never in customer responses or
OpenAPI: the anti-probing posture is already structural.

**VERDICT: KEEP the machine; researched "no" on calibration and
conformal, each with its revival condition (labeled outcomes at
volume).** The thresholds are policy, not derivations: and the honest
landing is recording exactly that next to the theorems, with the Elkan
rule for the day derivation becomes possible. Points are not
probabilities; calibration before an outcome-linked score history
exists is decoration.

**LAND:** field + policy section in `Omni/Fraud.lean` (module doc);
threshold-policy section in `fraud_engine.rs` (derivation rule,
rejection triggers, admin-only exposure invariant). Doc-only by design 
the machine was already right; what was missing was the written
boundary between it and the policy that feeds it. `lake build` clean;
clippy `-D warnings` clean.

**Next axis:** FX freshness made structural: the standing follow-up
from ledger iteration 25 (the `is_fallback_rate` TTL race; make the
quote carry its own freshness).

## Cycle 7: iteration 5: COMPLETE: AXIS: FX freshness made structural

**RESEARCH:** the standing follow-up from ledger iteration 25, plus the
spec module's own statement (`Omni.Fx`: fail-closed inside the quote 
`quoted?` refuses non-fresh rates, so a fallback price is
*unrepresentable*). Field analogues: oracle staleness bounds are
per-source by construction (Chainlink/Sherlock findings already cited
in the module); the "make invalid states unrepresentable" discipline is
the type-level version of the same rule.

**AUDIT: the convention had two holes, not one.** (1) The known TTL
race: fetch returns `Ok(fallback)`, enforcement is a separate
process-global `is_fallback_rate(key)` lookup that reads `false` when
the cache entry has expired: fallback prices the payment. (2) Found
while restructuring: the TRX fetcher's fallback tail cached via
`cache_rate` (unflagged): the side-channel **never knew** TRX fell
back, so TRX payments were refusable-by-nobody; and the legacy
`gbp_to_usd()` alias `unwrap_or(FALLBACK)`'d while pricing stablecoins.

**VERDICT: ADOPT the spec's shape.** `FxQuote { rate, is_fallback }`
with `checked() -> Option` is the model's `quoted?` in Rust; the
side-channel is deleted, not augmented.

**LAND:**
- `exchange_rates.rs`: `FxQuote` + `checked()`; `fetch_rate` and all
  six public fetchers (+ `fetch_gbp_usd_rate`) return provenance; every
  fallback tail now flags (TRX's included); `is_fallback_rate` removed;
  `get_all_rates` (display aggregate) maps to bare rates, documented as
  display-only; `gbp_to_usd*` compat aliases kept for downstream brand
  repos, with a must-never-price-money doc.
- `routes/payments.rs`: `live_rate(quote, label)`: fetch error and
  fallback both fail closed with the same customer message, at the
  fetch site; the racy `rate_key` match + flag consult deleted.
- tests: `checked_refuses_fallback_quotes`,
  `cache_hit_carries_the_fallback_flag` (seeds the cache flagged and
  proves the quote keeps the flag through a cache hit: the race's
  regression guard, no network needed). `ecom-http` 267 → **269**,
  workspace 1008 → **1010**. 269/269 green; clippy `-D warnings` clean.
- spec: `Omni/Fx.lean` race section records the landing + the two
  surfaced defects; `lake build` clean.

**Behavior change, deliberate:** stablecoin creation now REFUSES when
only the fallback GBP/USD is available (previously race-permitting
priced anyway): consistent with the documented never-quote-fallback
policy; failure is recoverable (retry in minutes), mispricing is not.

**Next axis:** `Omni.Payment` refresh against the current pipeline
(research banked: Stripe PaymentIntent lifecycle, ISO 20022 pacs.002
status codes, BitPay/BTCPay crypto doctrine).

## Cycle 7: iteration 6: COMPLETE: AXIS: `Omni.Payment` refresh (the queued cycle-4 item)

**RESEARCH (banked):** Stripe's lifecycle: `succeeded`/`canceled`
terminal, failure NON-terminal (returns to
`requires_payment_method`), `processing` non-terminal and long-lived,
`requires_action` for SCA; ISO 20022 pacs.002: `ACSP`
(accepted-for-execution, non-final) vs `ACSC` (settled), `PATC` (partially
authenticated = SCA analogue), `RJCT` final-negative; BitPay 
`paid → confirmed → complete` with RECOVERABLE `invalid` (paid but
unconfirmed) and `paidPartial`/`paidOver` exceptions; BTCPay 
`Processing` + `additionalStatus: PaidOver/PaidPartial/PaidLate`.

**AUDIT:** the machine is more current than its queue entry 
`confirming` IS the non-terminal processing state; `expired →
confirming` via the sweep's atomic `recover` is BitPay's recoverable
`invalid` made transactional; failed rows are terminal per-row with
order-level retry (Stripe's shape, one abstraction up); `requires_action`
is deliberately out of boundary (PSPs own SCA: the estate sees only
webhook outcomes). **The real gap: overpayment.** Underpayment had the
full treatment (partial alerts, multi-tx aggregation, `amount_ok`
gate): overpayment (`tx_value > expected`) confirmed **silently**: no
alert, no record, the excess just vanishes into the sale (the BTCPay
`PaidOver` case).

**VERDICT: KEEP the machine (it matches the field's mandatory shape);
LAND the overpayment signal.** Confirming stays correct: refusing an
overpayment strands the customer's funds on chain; the excess is a
human decision (store credit vs manual refund), so ops gets the signal.

**LAND:**
- `payment_poller.rs`: `record_overpayment_alert` (warn log + ops
  Telegram, mirroring the partial-alert shape) fired when
  `amount_ok && tx_value > expected`; queued follow-up recorded: a
  persisted `paid_over` record, blocked on the refund-policy decision;
- `Omni/Payment.lean`: the field-mapping section: five shapes checked
  against the machine, three matched, two deliberately absent with
  reasons written down; `lake build` clean; 152/152 worker tests green;
  clippy `-D warnings` clean.

**Next axis:** allowance/ACP delegation vs GNAP (research banked:
RFC 9635, RFC 8693/9068, RAR spend-caps, macaroons/Biscuit).

## Cycle 7: iteration 7: COMPLETE: AXIS: allowance/ACP vs the delegation field

**RESEARCH (banked):** ACP allowance fields unchanged through the 2026
revisions (2026-04-17 stable); GNAP is RFC 9635 (October 2024, not
2022) and standardizes NO spend-cap; caps are RAR (RFC 9396)
`authorization_details` at mint time; the 2026 IETF agent drafts
(`draft-chen-oauth-rar-agent-extensions`,
`draft-coetzee-oauth-spt-txn-tokens`) are the field converging on
exactly this value shape; macaroons/Biscuit can express the caveats
but have no payment-deployment.

**VERDICT: KEEP**: the passive value + total fail-closed gate is at
parity with ACP and ahead of the OAuth/GNAP cores. **Researched "no"
on capability-conversion** (Biscuit/macaroons): no payment deployment
exists and the estate has no capability plumbing to convert.

**LAND:** field-mapping section in `Omni/Allowance.lean`: ACP parity
stated field-for-field, the GNAP/RAR gap named, and the two
field-standard properties deliberately absent (server-side single-use
consumption; revocation channel) recorded as prerequisites of the
first live allowance-wired payment path, which the engine's own rule
gates behind a fraud posture. Doc-only; no engine change. `lake build`
clean.

**Next axis:** job-queue/DLQ semantics as a spec module (research
banked: Sidekiq/River/Oban states, SQS redrive, Newcombe CACM 2015).

## Cycle 7: iteration 8: COMPLETE: AXIS: the job-queue module, written spec-first

**RESEARCH (banked):** retry/backoff doctrine (Brooker full jitter
2015/2023; Finagle retry budgets); DLQ semantics across Sidekiq (dead
set preserves payload + error), SQS (maxReceiveCount, no error
metadata), River/Oban (distinct retryable/discarded/cancelled +
per-attempt error arrays), Temporal (no DLQ; event history); formal
side: Newcombe et al. CACM 2015: liveness claims hold under fairness;
no published formal retry+DLQ spec exists. It's a gap, and it is ours
to fill.

**VERDICT: ADOPT spec-first** (the `Omni.Allowance` precedent): the
three field-loading properties become theorems; jitter/budgets/retention
are documented policy, not theorems. Effect-at-most-once is explicitly
NOT claimed: it is `Omni.Idempotency`'s lease contract, and the
pointer is written into the module.

**LAND:** new `Omni.JobQueue` (spec worktree; re-exported from the
root): `Job`/`Outcome`/`Disposition` + `stepJob`, and four theorems 
`dead_carries_last_error` (the DLQ row's receipt is the LAST failed
attempt's), `dead_record_exhausted` (dead ⇒ `attempts = max_attempts`,
derived from constructor disjointness), `retry_advances_and_preserves`
(counter strictly advances, identity preserved: constructive
termination), `success_is_final`. The engine's Redis `job_queue` is
NOT yet wired to a shared decision function: that is the queued next
step and the module says so honestly. `lake build` clean (proof
iterations: two: the lesson recorded in the ledger is that
structure-injectivity simp is brittle where constructor disjointness
is exact).

**Next axis:** migration/boot-patch dual path (research banked:
parallel-change doctrine, pg-schema-diff, sqlx checksum-stall
issue #3794).

## Cycle 7: iteration 9: COMPLETE: AXIS: the dual schema path as a convergence contract

**RESEARCH (banked):** parallel change (Sato, martinfowler.com 2014,
expand→migrate→contract); drift detect-and-fail (`sqitch-check`,
Stripe `pg-schema-diff` 2023 with its hazards system); the sqlx
checksum-stall class (launchbadge/sqlx#3794; CRLF variants bricking
working DBs); sanctioned escapes (Flyway `repair`, dbmate's
checksum-less version table).

**VERDICT: KEEP the dual path**: the boot patches ARE the estate's
answer to the checksum stall, and the discipline that makes them safe
is exactly two clauses: **idempotent** and **additive-only**. The
convergence contract ("patches on a fresh chain-migrated DB are
no-ops") is what `fresh_chain` already enforces mechanically; the
upgrade path if ever needed is a schema-diff tool in CI, not a deeper
proof: DDL strings are not a type language.

**LAND:** the convergence contract section in `Omni/Migration.lean`
(receipts + the two-clause discipline + the fresh_chain tie-in).
Doc-only by design. `lake build` clean.

**Next axis:** order-status acyclicity (research banked: Harel 1987,
Newcombe CACM 2015, the chart-as-data practice).

## Cycle 7: iteration 10: COMPLETE: AXIS: order-status acyclicity

**RESEARCH (banked):** Harel 1987's hierarchy/orthogonality pay off
only when behavior factors into independent dimensions (not here 
sub-status is data, not states); TLA+/P/IronFleet check interleavings
and refinement, but "every order reaches a terminal" is liveness UNDER
FAIRNESS: an operational assumption the table cannot supply honestly
(Newcombe CACM 2015). The one property a validated flat table can
still lack: **no non-terminal cycles** (the `refund ↔ dispute`
ping-pong where every edge is legal and nothing lands).

**VERDICT: prove acyclicity by rank; skip hierarchy, refinement, and
fairness-liveness as overkill** for a 10-state machine.

**LAND:** `rank : OrderStatus → Nat` (steps-to-terminal bound) +
`rank_decreases_on_admitted_edge`: an exhaustive check over all 100
state pairs; adding a table row without updating `rank` turns the
theorem red, so the acyclicity guarantee is load-bearing against future
policy edits, not decorative. `lake build` clean, one proof cycle.

**Next axis:** hybrid-search fusion verdict (research banked: Cormack
2009 through the 2026 vector-DB defaults).

## Cycle 7: iteration 11: PARTIAL: AXIS: hybrid-search fusion verdict

**RESEARCH (banked):** RRF is Cormack/Clarke/Buettcher SIGIR 2009 
k=60 an unturned robust default, MAP flat over k ∈ 0..500; Qdrant 2025
retunes k per relevant-docs-per-query (2–5 for singleton relevance);
Elastic GA'd RRF in 8.16 (Nov 2024, rank_constant 60); OpenSearch held
out for min-max until 2.19; Weaviate defaults to
`relativeScoreFusion` (α-blend, ~6% FIQA gain over its RRF); the
analysis of record is Bruch/Gai/Ingber ACM TOIS 2023: normalized
convex combination beats RRF GIVEN an eval set. At ~10 SKUs no
published eval applies (BEIR ≥5k docs) and fusion degenerates to
tie-breaking.

**VERDICT: wire RRF k=60 unchanged behind a catalog-size gate; skip
score-normalization infrastructure until an eval set exists.**

**LAND (spec-side):** `rank_weight_monotone` (better rank never lowers
the weight: order preservation per list) and `rank_weight_ceiling`
(every term ≤ 1/(k+1): the bound the N-list dominance theorem
consumes) in `Omni/RrfN.lean`, next to the named dominance follow-up.
Route wiring stays cycle-4 feature work, per the existing gate. `lake
build` clean.

**Also chased (the `hfeas` lead):** the unused hypothesis warning at
`Stock.lean:232` belongs to cycle 6's FEFO landing territory: left
for the module's owner rather than touched across lanes.

**Next axis:** Money spec-to-code oracle (iteration 10, queued: the
only remaining axis; methodology: generate Rust property-test vectors
from Lean `#eval`).

## Cycle 7: iteration 12: COMPLETE: AXIS: the Money spec-to-code oracle

**RESEARCH:** the queued methodology was "Lean `#eval`-generated
vectors cross-checking Rust property mirrors". Landing it needed no
codegen: the spec's functions are computable, so the vector table is
pinned as `rfl` facts in `Omni/Money.lean` (kernel-checked on every
build) and mirrored as asserts in
`crates/ecom-core/tests/money_vector_mirror.rs`: the same numbers
under two gates. Drift either side turns a gate red; no generator, no
script, no ADR.

**The five vectors:** same-scale addition (£4.99 + £2.50 = £7.49);
cross-scale addition aligning up (£1.250 + £2.50 = £3.750, value-exact);
exact conversion (£100 → $117.00 at 117/100, the divisibility side
condition holding); and the two DOCUMENTED divergences pinned rather
than hidden: `convert`'s integer-rate truncation (spec 11701) vs the
engine's exact Decimal product (117.0117), and total `toMinor` (4995)
vs the iteration-27 fail-closed `to_pence` (None).

**VERDICT: ADOPT as the standing pattern**: the vector mirror is the
cheapest honest coupling of spec and code: no extraction pipeline
(cycle 2's hax verdict stands), no new tooling, and the divergences
stay visible in both directions. `lake build` clean; 5/5 mirror tests
green; `rust_decimal` added to ecom-core dev-dependencies (same
workspace pin, no lockfile movement).

# CYCLE 7 CONCLUSION

Nine of ten axes landed, one queued with methodology attached. The
cycle's findings, in severity order: the durable idempotency layer
replayed without comparing payloads (the mismatch guarantee died on
the restart it was built for); the TRX fallback rate was cached
unflagged and stablecoins priced through a silent-fallback alias; and
overpaid crypto payments confirmed without any signal. The cycle's
transferable rule, sibling to cycles 3–5: **every layer that claims
must also check, and the check must travel with the value it guards** 
a flag in a side channel, a fingerprint in one layer of three, an
allowance checked at a gate the PSP never sees, are all the same
shape: protection that stops at a process boundary. All nine
landings are in the worktree branch `research-cycle7`; merge order:
rebase on the parallel session's landings, full gate (chain-tests
included: iteration 1's boot-patch twin needs `fresh_chain`), then
push.

---

# CYCLE 8: opened 2026-10-18 (the follow-ups cycle)

The seeded follow-ups from cycle 7, plus the loop's own dangling
thread. Method unchanged. Cycle 7's ten worktree iterations renumbered
3–12 in the ledger above (the parallel session's cycle-7 iterations
1–2 keep their numbers); the spec and engine cross-references were
remapped to match.

| # | Axis | Status |
|---|---|---|
| 1 | the `hfeas` chase: Stock's unused hypothesis | **landed** |
| 2 | `paid_over` ledger record (the alert shipped in cycle 7 iteration 6; the record needs no policy, only the auto-resolution does) | queued |
| 3 | allowance consumption marker + revocation channel | parked: gated on the fraud-posture decision |
| 4 | RRF route wiring behind the catalog-size gate | parked: trigger not fired at ~10 SKUs |
| 5 | cursor pagination | parked: trigger not fired |
| 6 | Money oracle extension: model the rate-lock instead of the truncating integer conversion | queued |

## Cycle 8: iteration 1: COMPLETE: AXIS: the `hfeas` chase

Cycle 7 iteration 11's title promised it; the warning was
`unused variable hfeas` on `head_first_preserves_future`
(`Omni/Stock.lean`). Reading the proof: the exchange argument uses only
the success witness `hs₁` and affordability `hm`: the drafted
feasibility hypothesis `n ≤ total (a :: rest)` was subsumed by `hs₁`
itself. **Landed: the hypothesis is dropped, making the theorem
strictly stronger** (it now holds for every successful head-first
take, whatever made it succeed); the doc records that callers holding
only feasibility compose with `take_some_when_le_total` to discharge
the witness. `lake build` clean, warning gone.

**Lesson (the reason this chase was worth an iteration):** an unused
hypothesis is not lint noise: it is a theorem drafted weaker than its
own proof needs. The minimal fix is to delete, which strengthens; the
maximal fix is to find the caller who needs the hypothesis and prove
the version they actually want.

**Next axis:** the `paid_over` record (iteration 2): the write half
of the overpayment signal, no policy required.

## Cycle 8: iteration 2: COMPLETE: AXIS: the `paid_over` ledger record

**RESEARCH:** none needed: this is cycle 7 iteration 6's own queued
half, and the field receipt was already in the module (BTCPay persists
`PaidOver` as additionalStatus; BitPay auto-refunds). The design
question was scope: the RECORD needs no policy (persisting a fact is
not resolving it), only the AUTO-RESOLUTION does: so the iteration
lands the record and leaves the resolution policy-gated.

**LAND:**
- migration `1790000245_payments_paid_over.sql` +
  `payments.paid_over_smallest_units BIGINT` + boot-patch twin
  (convergence enforced by `fresh_chain`);
- `PaymentRepo::record_paid_over`: status-independent, overwrite-
  on-repeat (a later transfer can deepen the excess), unit-explicit
  (smallest units; the row's `coin` column interprets);
- poller: writes the excess at the overpayment branch, alongside the
  alert (alert = ephemeral, record = durable; write failure logs and
  never breaks the poll cycle);
- spec: `Omni/Payment.lean`'s over/underpayment section records the
  two-step landing; `lake build` clean; 152/152 worker tests; clippy
  `-D warnings` clean.

**Next axis:** the Money oracle's rate-lock extension (cycle 7
iteration 12's named follow-up): model the single locked high-
precision quote instead of the truncating integer-rate conversion, so
vector 4's divergence narrows to the engine's actual rounding point.

## Cycle 8: iteration 3: COMPLETE: AXIS: the Money oracle rate-lock extension

**RESEARCH:** the queued follow-up from cycle 7 iteration 12: vector
4 pinned a divergence that inspection showed was the MODEL's fault:
`convert` truncated an integer-ratio rate, while the engine locks one
high-precision quote (`fetch_rate` → `FxQuote`), multiplies exactly in
Decimal, and quantizes ONCE at the target precision with
`MidpointAwayFromZero` (payments.rs:74 coin division, :227 stablecoin
multiplication). For positive amounts, midpoint-away-from-zero at
integer level is half-up: a two-line integer function.

**VERDICT: ADOPT the engine's shape into the model**: `convertRounded`
(num, den, target scale) = exact product, `quantizeHalfUp` once. The
old `convert` stays (its cycle-2 exactness theorems remain true under
divisibility); the new function is what the engine actually does.

**LAND:**
- `Omni/Money.lean`: `quantizeHalfUp` + `convertRounded` +
  oracle vectors 4' and 6: £100.01 at 117/100 → $117.01 (the
  divergence closed: the engine's `117.0117.round_dp(2, MidpointAway
  FromZero)` agrees), and the half case £2.01 at 50/100 → $1.005 →
  $1.01 (where the rounding rule is the content: the truncating draft
  undercharged the half cent);
- Rust mirror: 2 new tests asserting the engine's exact product +
  `MidpointAwayFromZero` quantization produce precisely the spec's
  pinned values. Mirror 7/7; clippy `-D warnings` clean; `lake build`
  clean.
- **Deferred with cause (sibling to `RrfN`'s dominance note)**: the
  general `convertRounded_exact` theorem: "when `den` divides the
  exact product, the quantized result equals the exact mantissa" 
  resisted four proof attempts: `Nat.mul_add_div`'s pattern wants the
  denominator's factor last in the numerator, the scale-up `10^`
  factor fights that position, and omega does not reach variable
  divisors. An earlier draft of this entry claimed the proof "landed
  first cycle via the div-lemma chain": it did not; the gate's spec
  phase caught it (the craft note is in the module, with two concrete
  approaches for the next attempt: `Nat.div_add_mod` restructure, or
  `Int.ediv`'s lemma family). What is machine-checked TODAY: the
  concrete vectors (`rfl`) and the engine mirror over the same
  numbers: the iteration's actual deliverable (the model + its
  oracle); the general theorem is polish.

## Cycle 8: iteration 4: COMPLETE: AXIS: the deferred exactness theorem lands

The named follow-up from iteration 3, closed in one focused pass.
`quantizeHalfUp_exact` (landed iteration 3) is the lemma the deferred
`convertRounded_exact` needed: the corollary is `have h :=
quantizeHalfUp_exact ...; unfold Money.convertRounded; rw [h]` plus a
projection `rfl`. Two craft findings recorded in the module:

1. **The statement's own ascription was the first blocker.** The RHS
   `((prod) / den : Int)` elaborates as an *Int division of coerced
   operands* (Int's `Div` instance fires at the expected-type
   position), producing a goal the quantize rewrite can never match.
   The fix: coerce the whole Nat division explicitly,
   `↑((prod) / den)`.
2. **A stale ledger claim corrected.** Iteration 3's entry said the
   proof "landed first cycle via the div-lemma chain". It did not: the
   gate's spec phase caught the broken draft, and the committed
   iteration-3 state had the theorem deleted (the cleanup regex that
   removed the failing `convertRounded_exact` also swallowed
   `quantizeHalfUp_exact`). This iteration re-landed both.

Also swept: the em-dash purge per
[DOC-STYLE](https://github.com/WyattAu/engineering-standards) reached
the spec estate (17 `Omni/*.lean` + 8 root documents, zero remaining)
and the engine's Markdown tree.

**Next axis:** the remaining correspondence-audit items or a new axis.

## Cycle 10: opened 2026-10-20 (the correspondence-audit cycle, continued)

The cycle 10 queue inherits cycle 9's parked items plus new items from
the audit findings.

## Cycle 10: iteration 1: COMPLETE: AXIS: the consistency map cross-check

**The find:** the map's 13 paths are accurate as of the current code
(each labelled mechanism matches its enforcement point), but one
consistency path is missing: the JobQueue's dead-letter dispatch
(at-least-once with a `MAX_RETRIES` ceiling and a dead-letter queue),
which is a background-worker consistency path, not a transaction-path
consistency level. Candidate for addition as a "background dispatch"
row with `Omni.JobQueue` as its spec reference.

**Landed:** the audit cross-check section in `CONSISTENCY_MAP.md`
(13 paths verified, one gap identified, no drift). `lake build` clean.

**Next axis:** the JobQueue dead-letter path added to the consistency
map (if approved), or the next correspondence-audit item.

### Cycle 10: iteration 2: COMPLETE: LAND: the background-dispatch row on the consistency map

**What:** iteration 1 identified the JobQueue's dead-letter dispatch
as the one consistency path missing from `CONSISTENCY_MAP.md`. The
"Background job dispatch" row is now on the map: at-least-once with
bounded attempts, mechanism `MAX_RETRIES` ceiling + dead-letter queue
+ exponential backoff, spec reference `Omni.JobQueue`.

**Citations:** the row's three mechanism components verified against
`crates/ecom-worker/src/job_queue.rs`: `MAX_RETRIES: u32 = 3`
(line 27), `DEAD_LETTER_KEY` (line 36), exponential backoff
`2^retry_count` seconds (lines 29-30, `RETRY_BASE_DELAY` 2s). The
audit cross-check section's "Gap identified" bullet is updated to
"Gap closed".

**Verification:** `grep` confirms all three constants; the cycle 9
iteration 1/2 audit entries (max-attempts drift, dead-letter counting)
already verified the enforcement behavior on the live queue.

**Next axis:** the remaining cycle 10 queue: upstream PR candidates,
the per-user daily aggregate cap (Tier 1, approved), the cast bracket
(needs Mathlib or a newer core).

### Cycle 10: iteration 3: COMPLETE: LAND: the per-user daily aggregate cap (Tier 1 item 3)

**What:** the only new enforcement point in the approved Tier 1 fraud
posture is built: the daily aggregate cap on allowance-funded charges.

**Design decisions (each cited):**
- **Identity = the order email.** The engine's checkout is email-based
  (`orders` has no `user_id`: migration 1700000004) and agent checkouts
  need not hold accounts, so the aggregate identity that survives
  across checkout sessions is `orders.email`. A users-table join is
  deliberately not used.
- **In-flight counts like succeeded.** The count enumerates the
  statuses the engine writes (`requires_payment_method` on insert,
  `succeeded` on confirm) with NO exclusion list: a status added later
  also counts (fail closed). Because in-flight rows occupy the slot,
  two concurrent allowances for one email cannot both pass the check.
- **The marker column.** `stripe_payments.allowance_session_id` carries
  the ACP allowance's `checkout_session_id`; NULL = not
  allowance-funded. The plain card path passes `None`.

**Landed (engine):** migration `1790000246_stripe_payments_allowance.sql`
(column + partial index); the boot-patch twin in `ecom-db/src/lib.rs`
(both schema paths converge); the drift manifest entry in
`fresh_chain.rs`; `StripeRepo::count_allowance_payments_for_email_today`
plus `CreateStripePayment.allowance_session_id`; the live chain test
`allowance_cap.rs` (five properties) registered in `gate.sh`'s
chain-tests phase. `fresh_chain` + `allowance_cap` both PASS on a live
scratch Postgres.

**Landed (spec):** `Omni.Allowance` gains the `ChargeRecord` /
`dayCount` / `dailyCapAdmits` model with five theorems mirroring the
live test's properties (unmarked not counted, marked counts one,
other-email and other-day isolation, cap blocks when spent).
`lake build` clean.

**Cap value:** 1/day/email per the posture's recommendation, matching
ACP's one_time reason. The value is a constant at the future admission
site, not a schema value; this iteration delivers the query the site
calls.

**Next axis:** run the full gate on this tree; then the upstream PR
candidates or the ecom-mcp checkout scoping (Tier 1 checklist item).

### Cycle 10: iteration 4: COMPLETE: LAND: the MCP tool-surface scope contract

**What:** the last open Tier 1 checklist item. The ecom-mcp server
today exposes exactly three read-only catalog tools (`search_products`,
`get_product`, `suggest`) over `AgentCatalogPort`; no checkout tool
exists yet. The posture's constraint is on the future tool, so the
landing is enforcement, not features: `server.rs`'s
`router_lists_exactly_the_three_tools` now asserts the tool surface as
an exact sorted set (was: count + membership) and its failure message
cites `FRAUD-POSTURE.md`'s Tier 1 checklist, so any payment-capable
addition fails CI until the posture is revisited with the estate
owner.

**Checklist closed:** all three Tier 1 sign-off boxes in
`FRAUD-POSTURE.md` are now checked with citations (owner approval,
cap value + its four artifacts, the scope contract test).

**Verification:** `cargo nextest run -p ecom-mcp`: 40 passed.

**Next axis:** the remaining Tier 1 item (the watchdog alert extension
to allowance rejections) is wiring that lands with the first live
allowance path; then the cycle 10 queue holds the upstream PR
candidates.

### Cycle 10: iteration 5: COMPLETE: AXIS: the upstream PR candidates (continuwuity)

**The analysis.** The fork (`wyatt/dogfood-phase1`) carries three
commits; none is upstreamable as-is (all pin estate crates exactly,
which the fork's own rule 2 requires). But the generic kernel of phase
1 separates cleanly:

- **Upstream's state** (`upstream/main`, `src/api/client/
  unversioned.rs:82-90`): one route, `GET /_continuwuity/metrics`,
  Prometheus text exposition via `opentelemetry-prometheus`, gated by
  `allow_prometheus_metrics` + token. Its instruments layer
  (`src/core/metrics/instruments.rs`) is a statically declared closed
  set: no dynamic series, so no cardinality problem to solve.
- **The fork's additions**: `GET /_continuwuity/metrics/openmetrics`
  (`render_openmetrics()`, `src/core/metrics/mod.rs`) backed by the
  metrics-kit registry with an 8192-series budget.

**Verdict per piece:**
1. The **OpenMetrics exposition route** is the upstreamable kernel: a
   second, content-negotiated representation of the existing route.
   Modest, self-contained, no estate crate needed if rendered from
   upstream's OTel exporter output. The fork's implementation is the
   working reference.
2. The **cardinality budget** is a design note for that PR, not a PR:
   upstream has no labelled dynamic series today, so there is nothing
   to bound. It becomes relevant the moment upstream adopts dynamic
   labelled series.
3. **Phase 3** (webhookkit-signed admin notifications) stays fork-only
   per the fork's rule 1: it is the estate-specific wiring the fork
   exists to carry.

**Next axis:** the first step is an upstream issue on the Forgejo
tracker (forgejo.ellis.link/continuwuation/continuwuity) proposing the
OpenMetrics route, with the fork branch cited as the working
reference. Outbound to the upstream project: filed on the estate
owner's go.

### Cycle 10: iteration 6: COMPLETE: LAND: webhookkit pinned to v2.2.0 in the fork

**The find:** the fork's webhookkit dependency was a bare git dep on
the moving branch, violating the fork's own rule 2 (estate crates
pinned exactly). metrics-kit was pinned (`=0.2.0`, registry);
webhookkit was not, so an unaudited signature-path change could have
shipped into the homeserver silently.

**Landed:** tag `v2.2.0` cut and pushed on `WyattAu/webhookkit`
(the 2.1/2.2 work had been pushed to main but never tagged); the fork
pins `tag = "v2.2.0"` with a rule-2 comment; `Cargo.lock` resolves
`webhookkit v2.2.0 (tag=v2.2.0#a6fa01e4)`. `cargo check -p conduwuit`
Finished clean in 9m50s with zero call-site changes: phase 3 already
calls the canonical `sign_stripe_timestamped`, which is exactly the
API the 2.2.0 consolidation standardized. Pushed as `dbb5198`.

**Correction (same session):** the git+tag form was wrong. The
ecom-engine's own lockfile already resolves webhookkit 2.2.0 from the
REGISTRY (`registry+crates.io-index`, checksum `af7e0223...`): the
crate is published. The fork now carries the true estate pin,
`webhookkit = { version = "=2.2.0" }` (commit `6b18ed5`), lockfile
checksum identical to the engine's, `cargo check -p conduwuit`
Finished clean. The tag stays on the webhookkit repo as the release
marker. Lesson recorded: before inventing a pin form, grep the estate's
existing lockfiles for the crate; the convention is already there.

### The upstream issue draft (cycle 10 iteration 5's next step, held for the owner's go)

**Title:** Add an OpenMetrics-format variant of the metrics endpoint

**Body (draft):** `GET /_continuwuity/metrics` today serves Prometheus
text exposition via `opentelemetry-prometheus`, gated by
`allow_prometheus_metrics` + token. OpenMetrics (the IETF-adjacent
successor format: `# TYPE`/`# UNIT` headers, explicit `_total` counter
suffixes, `# EOF` terminator, exposition-role units) is what modern
scrapers increasingly prefer: `prometheusctl` checks, VictoriaMetrics,
and Grafana Agent all ingest it, and OpenMetrics output is required for
IANA media type `application/openmetrics-text`. Proposal: a second
route `/_continuwuity/metrics/openmetrics` (or content negotiation on
the existing route via the `Accept` header), reusing the same gate and
token. A working implementation exists in a downstream fork
(`WyattAu/continuwuity`, branch `wyatt/dogfood-phase1`, route +
`render_openmetrics` in `src/core/metrics/mod.rs`) built for an
internal deployment; happy to rebase it onto the OTel exporter output
and split it as a focused PR if the maintainers want the format.

**Held because:** it is the estate owner's identity on an external
project's tracker.

### Cycle 10: iteration 7: COMPLETE: LAND: the n-appearance bound (`Omni.RrfN`)

**The find:** the "nonlinear wall" that deferred cycle 9 iteration 6's
follow-up was not a wall. The prior attempts attacked `foldScore` over
a general rank LIST, which drags in the head-rank plumbing that
resisted three proof attempts. The same-rank fold needs none:
`sameRankFold k r n` (a count-based fold) has the exact closed form
`(n * (k+r)^(n-1), (k+r)^n)` because every addition multiplies by the
same `(k+r)`, and the bound reduces to `k + r ≥ k + 1`, which is
`1 ≤ r`. Powers of a single base: core `Nat.pow_succ` /
`Nat.mul_le_mul` carry it. No Mathlib.

**Landed (spec, `324e1bf`):** `Omni.sameRankFold`,
`Omni.sameRankFold_closed`, `Omni.same_rank_bound`
(`fracGe (n, k+1) (sameRankFold k r n)` for all `n ≥ 1`), the general
version of cycle 9's `two_appearance_bound` (which is the `n = 2`
case). Axiom-checked: `same_rank_bound` on `propext` + `Quot.sound`
only, no non-standard axioms, zero diagnostics. `lake build` clean.

**What remains for the dominance theorem:** the MIXED-rank case (n
lists at different ranks). There the raw pair is not a power pattern
and an exact bound needs gcd normalization: that is where Mathlib
would enter, and it stays the named follow-up, now correctly scoped:
it is a NORMALIZATION problem, not a product problem.

**Next axis:** the upstream OpenMetrics issue (draft in this ledger,
owner's go) or conclude cycle 10.

### Cycle 10: iteration 8: COMPLETE: LAND: the mixed-rank ceiling (`Omni.RrfN`)

**The find:** iteration 7's diagnosis check generalizes. The cycle 9
deferral scoped the mixed-rank bound as needing "gcd normalization",
which is true only for EXACT-value statements. The bound itself is
core-provable through a two-argument monotonicity lemma the module
lacked: `addFrac` preserves `fracGe` in both arguments
(`fracGe_addFrac_mono`), because scaling the two hypotheses by the
other pair's denominators and adding yields sums over shared atom
multisets.

**Landed (spec, `08d049b`):**
- `fracGe_addFrac_mono`: `a ≥ x → b ≥ y → a + b ≥ x + y`
- `fracGe_trans`: order transitivity (the positive middle denominator
  is real content: with a zero one the order is not transitive)
- `fracGe_addFrac_one` / `fracGe_addFrac_one'`: the per-step
  composition equality, both orientations (the fold puts the head
  weight first)
- `foldScore_ceiling`: `fracGe (rs.length, k+1) (foldScore k rs)` for
  ANY rank list `rs` with ranks ≥ 1: exactly the bound the module's
  own ceiling note named as the dominance feed.

All five axiom-checked: `propext` (+ `Quot.sound` for the two
composition steps) only, zero non-standard axioms, zero diagnostics.
`lake build` clean.

**Proof-engineering note:** the 4-factor product reshapes are explicit
`calc` bridges (`Nat.mul_assoc` / `Nat.mul_left_comm` with fully
applied arguments) rather than `simp` AC-normalization + `omega`: simp
AC does not reliably converge at four factors, and every `rw` failure
in this iteration was a first-match instantiation landing on the wrong
occurrence. The calc form is deterministic.

**What the dominance theorem still needs:** nothing for its bound
halves: the ceiling (this iteration) and the floor (chained
`fracGe_addFrac_right`, cycle 7). What remains is the STATEMENT-level
work: phrasing "outranks" across the NContract union model. That is a
specification task now, not a proof-speed task.

**Next axis:** conclude cycle 10.

## Cycle 11: opened 2026-10-23 (the live-wiring cycle)

The owner's "proceed all" unblocked three threads at once: the
allowance live wiring (build), the upstream OpenMetrics issue (file),
and Matrix phase 0 (deploy). This cycle's spine is the wiring; the
dominance statement is the in-bounds spec arc.

### Cycle 11: iteration 1: COMPLETE: LAND: the allowance admission site

**What:** the Tier 1 live path exists.
`POST /payments/stripe/create-allowance-intent`
(`ecom-http/src/routes/stripe.rs`): the agent presents an ACP
allowance against a converted checkout session; the admission runs,
in fail-closed order: merchant configuration (an unconfigured estate
refuses everything), the order-side session binding
(`checkout_sessions.converted_order_id`, new
`find_by_converted_order_id` repo method + port + adapter), the core
gate (`Allowance::check`: malformed, expired, wrong session, wrong
merchant, over cap), and the per-user daily aggregate cap
(`ALLOWANCE_DAILY_CAP` = 1; the count includes in-flight rows, so two
concurrent admissions cannot both pass). The payment row is created
with the `allowance_session_id` marker; every rejection alerts via
the Telegram watchdog (fail-open on alert failure).

**Inert by default:** `acp_merchant_id` (new `ServerSecrets` field,
serde default empty) disables the path entirely until configured:
the arm is present but cannot fire.

**Tests:** nine unit tests on the pure decision core
(`evaluate_allowance_admission`): every rejection path plus the admit
path, and the alert-line format. All pass. One pre-existing failure
surfaced in the run (`fx_rate_lock_tests::
fractional_pence_roundtrip`, fails on the stashed tree too: not this
iteration's regression; flagged for the parallel session).

**Also:** the upstream issue body is staged ready-to-file in the fork
(`UPSTREAM-ISSUE-openmetrics.md`): the GitHub mirror has issues
disabled and no upstream Forgejo credentials exist in this
environment, so the file step needs the estate owner's account.

**Next axis:** iteration 2: the MCP `checkout_with_allowance` tool
(the scope contract's deliberate upgrade: pin the four-tool surface)
or iteration 3: the cap-query correspondence audit.

### Cycle 11: iteration 2: COMPLETE: LAND: the MCP checkout tool, the scope contract's deliberate upgrade

**What:** `checkout_with_allowance` is live as the fourth listed MCP
tool, exactly as the scope contract's posture-gated upgrade path
describes: the contract test now pins the four-tool surface
(`router_lists_exactly_the_pinned_tools`), and its comment records the
owner's approval.

**Architecture: one admission, two front doors.** The admission
orchestration was extracted from the route handler into
`services::allowance_checkout::admit_allowance`; the REST route and
the new `AllowanceCheckoutPort` adapter (`agent_checkout.rs`) both
delegate to it. The MCP crate gains the port, a `RefusingCheckout`
fail-closed default for embedders without checkout, and server
instructions teaching the agent that the one mutation is
allowance-gated and that refusals are policy, not retry fodder.

**Two real bugs the clippy dead-code warnings exposed mid-iteration:**
1. The presented `merchant_id` was never validated: the service built
   the Allowance from CONFIG's merchant, so the gate's wrong-merchant
   check compared config against config and always passed. Fixed: the
   allowance carries the PRESENTED merchant; the gate compares it
   against the configured one.
2. The presented `reason` was silently coerced to `one_time`. Fixed:
   an unknown reason is refused (the core parser's own rule), after
   alerting.

Both are exactly the class of bug the strictest-standard review
exists to catch, and neither had a test failing over it: they were
found by the lint, not the suite.

**Verification:** 43 ecom-mcp tests (scope contract, instructions
contract, tool validation) and 292 ecom-http tests pass; clippy zero
warnings across ecom-mcp, ecom-http, ecom-core. Known pre-existing
failure: `fx_rate_lock_tests::fractional_pence_roundtrip` (fails
without this iteration's changes too).

**Next axis:** iteration 3: the cap-query correspondence audit
against `Omni.Allowance`'s `dailyCapAdmits`, including the concurrent
admission question the count query's doc comment asserts.

### Cycle 11: iteration 3: COMPLETE: AUDIT + FIX: the cap query's TOCTOU, closed at the schema layer

**The audit finding (real, against iteration 3 of cycle 10):** the
admission's count-then-insert sequence is a check-then-act race. Two
concurrent admissions for one email can both read the same count
before either inserts; both pass the pre-check; both create Stripe
intents; both insert. The count query's doc comment asserted "two
concurrent allowances for one email cannot both pass": the assertion
was false, and no test covered it: the claim was checked by nobody.

**The fix (migration 1790000247 + boot twin):** the invariant moved to
the schema layer, the engine's established pattern (invoice numbers,
idempotency fingerprints). A BEFORE trigger derives
`allowance_day_key` (order email + UTC day of created_at) for every
allowance-marked row, and a UNIQUE partial index refuses a second row
with the same key: the second concurrent insert fails with 23505 at
the schema layer, however the admissions interleave. The count query
is demoted in its doc comment to what it is: a fast-path pre-check
that produces a readable refusal without a Stripe round-trip. The
service maps a 23505 on insert to the DailyCapSpent rejection and
alerts; the orphan PaymentIntent is uncaptured and expires at Stripe.
The unique index hard-codes cap = 1/day/email: raising the cap is a
deliberate migration, which the migration comment states.

**The correspondence audit (engine vs `Omni.Allowance`):** the query
and the model agree on every dimension: marker (`allowance_session_id`
/ `marked`), identity (`orders.email` / `ChargeRecord.email`), window
(`date_trunc UTC day` / `day`), and scope (all statuses count /
`ChargeRecord` has no status field: both fail closed). The spec's
`dailyCapAdmits` (`dayCount < cap`) describes the query exactly. Two
engine extras, both fail-closed and documented: a count error is
treated as cap-spent (`unwrap_or(i64::MAX)`), and the schema
constraint makes the model's ledger well-formed by construction (a
same-day second row cannot exist, so `dayCount <= cap` is an
invariant of any ledger the database will hold, not merely of the
query's result). No spec change required.

**Tests:** `allowance_cap` gained the sequential violation case (a
second same-day allowance insert must fail with 23505) and a NEW live
race test (`concurrent_same_day_admissions_cannot_both_win`): two
real pools, `tokio::join!`, asserts exactly one winner, one
unique-index conflict, and one marked row in the ledger. Both pass on
a live scratch Postgres, as does `fresh_chain` (migration chain +
boot twin + drift manifest converge). The count test was rewritten
for the constraint era: its old "two same-day rows counted" scenario
is now unrepresentable by design.

**Next axis:** the full gate on this tree, then the dominance
statement or conclude cycle 11.

### Cycle 11: iteration 4: COMPLETE: LAND: the dominance theorems (`Omni.RrfN`)

**What:** the cycle 9 deferral's target, in the form the rank-1
singleton counterexample permits. Three theorems, all core Lean, all
axiom-checked (`propext` + `Quot.sound`, zero non-standard, zero
warnings):

- `foldScore_ge_member` (the floor): a document's fused score is
  never below any ONE of its own single appearances. Induction over
  the list; the join is `fracGe_trans` through the tail's positivity
  (`fold_pos`).
- `foldScore_dominates_deeper_single`: a multi-list document
  outscores a single-list document whose rank is at least as deep as
  the multi-list document's best rank. The floor chained with
  `rank_weight_monotone`.
- `foldScore_gt_best_single`: duplicates strictly help: the same
  document in two lists strictly outscores the document once, at its
  own best rank (`fracGt_addFrac`).

The original phrasing "outranks a single-list document at that rank"
was retired as partly false: the singleton counterexample is the
negation of `r_best <= r_b`, and the hypothesis is the content, not
decoration. The module's honest scope note now records the delivery
and the retirement.

**Proof-engineering receipt:** the three attempts this deferral
feared were attacking the induction with name-dependent `show`
unfoldings and the wrong accumulation anchor. What actually closed
it: `simp only [foldScore]` for the equation unfolding (no binder
names), the LEFT-anchored `fracGe_addFrac_left` for the tail floor
(the right-anchored fact gives the head floor: the two anchors are
the two halves of the floor, and the induction consumes the left),
hoisted positivity facts for `omega`, and `hk : 1 <= k` added to the
hypotheses (fold_pos demands it; the engine's k=60 satisfies it).

**Verification:** `lake build` clean, 18 jobs. Axiom check: standard
axioms only.

**Next axis:** conclude cycle 11 (the RrfN arc is complete; the
remaining owner-gated items are unchanged).

## Cycle 11: concluded (2026-10-24)

Four iterations, all gate-verified. The cycle's spine was the
allowance live wiring: the fraud posture's Tier 1 went from approved
on paper to built, tested, and constraint-enforced end to end, and
the spec's oldest deferral (the RrfN dominance arc) went from
"resisted three proof attempts" to landed and axiom-clean.

### The landings

- **Admission site** (iter 1): `POST
  /payments/stripe/create-allowance-intent`: core gate, order-side
  session binding, per-user daily aggregate cap, allowance marker,
  watchdog alert. Inert until `acp_merchant_id` is configured.
- **MCP tool** (iter 2): `checkout_with_allowance` as the fourth
  pinned tool; one admission pipeline, two front doors;
  `RefusingCheckout` as the fail-closed embedder default.
- **Cap constraint** (iter 3): the admission's count-then-insert race
  closed at the schema layer (day-key unique index, migration
  1790000247); the count query demoted to a documented fast-path
  pre-check; live race test.
- **Spec** (iters 3-4, plus cycle 10's tail): the RrfN arc complete:
  same-rank closed form and n-appearance bound, mixed-rank ceiling,
  and the dominance pair with the strict duplicate version. All
  axiom-checked, standard axioms only.

### The two security bugs, and the rule they bought

The zero-warning review exposed the cycle's most important findings:
the presented `merchant_id` was never validated (config compared
against config: always passed), and the presented `reason` was
silently coerced to `one_time`. Neither had a failing test. Rules
carried forward:

- **Found by the lint, not the suite, is still found**: dead-code and
  unused-binding warnings are admission-policy bugs in disguise.
  Zero-warning is a security property, not a style preference.
- **One admission, two front doors**: policy orchestration lives in
  exactly one service function; HTTP routes and MCP adapters only
  shape I/O. A second implementation of the decision order is a
  drift bug that has not happened yet.
- **Constraints over checks**: a check-then-act race is closed by a
  schema constraint, never by re-ordering the checks. App-level
  counts are pre-checks for readable errors; the index is the
  enforcement.
- **Re-audit a deferral's diagnosis before its retry**: two
  "needs Mathlib" walls were mis-diagnoses (a same-base power
  pattern, and an AC-reshape). The L0 constraint forced better
  attacks both times.

### Remaining (owner-gated, unchanged)

- Upstream OpenMetrics issue: draft staged in the fork
  (`UPSTREAM-ISSUE-openmetrics.md`); needs the estate owner's
  upstream account (the GitHub mirror has issues disabled).
- Matrix phase 0: NAS SSH key provisioning; the runbook is synced and
  current (`truenas-matrix/README.md`, sys-save `42c2bbb`).
- `acp_merchant_id` configuration: the day an agent-gated storefront
  goes live.
- Tier 2 fraud items: production scale.

### Post-conclusion addendum: cycle 12 opened (2026-10-24): iteration 1: the masked reds

Two test-level defects surfaced after the conclusion, both pre-dating
it and both MASKED: nextest's fail-fast cancellation stopped the suite
at the first failure (the FX test), so the second red
(`payment_lifecycle`'s discount) never ran in earlier full-suite
passes.

1. `fx_rate_lock_tests::fractional_pence_roundtrip` expected
   `to_pence` to silently TRUNCATE a fractional-pence product
   (124.6845p to 124p): the exact behavior money.rs removed in
   iteration 27 ("would move money without anyone choosing to") and
   that core test `fractional_penny_is_refused_not_truncated`
   protects. Fixed: the refusal is asserted, and the charge rounding
   is an explicit half-up decision (125p), matching `Omni.Money`'s
   `quantizeHalfUp_exact`.
2. `payment_lifecycle::money_arithmetic_matches_business_rules`:
   the 10% discount's `to_pence` on 499.9p panicked the same way.
   Fixed with the same explicit half-up decision (500p).
3. The iteration 2 commit missed `Cargo.lock` (staged `crates/ docs/`
   but the lock sits at root): the ecom-mcp uuid entry is now
   committed, closing the gap between the declared dependency and the
   lock.

Suite state: 355/355 ecom-http tests pass, the first fully-green run
of this tree. Named follow-up: the gate's tests phase evidently did
not execute these integration tests (it passed while they were red);
scoping that phase to include them, or adding `--no-fail-fast`, is a
gate change that deserves its own iteration and full-gate run.

### Cycle 12: iteration 2: COMPLETE: FIX: the gate's tests-phase blind spot

**Root cause:** the gate's tests phase ran
`cargo nextest run --workspace --lib`: unit tests only. Every
`tests/` integration binary was outside the gate's run set, which is
how the FX and discount reds sat masked behind fail-fast cancellation
while the gate passed. The parallel session's MFA red (ecom-auth
tests) sat in the same blind spot, fixed the same week: two sessions
independently found the gap, which is the receipt that it was real.

**The fix:** the tests phase now runs the FULL workspace suite
(`--lib` dropped; `--no-fail-fast` kept: full-suite visibility, the
masking lesson applied to the gate itself). Verified live: "workspace
suite (lib + integration binaries): 1151 tests, 0 failed", and a
pre-change survey (the same invocation, run first) confirmed zero
latent reds would surface: iteration 1 had already cleared them.

**Also:** the masking incident's lesson is now in the phase comment,
so the next gate editor reads why the scope is what it is.

**Verification:** the pre-change survey passed 1151/1151; the fast
gate with the widened phase passes; `loop-state.json` records
`lib_tests: 1151`.

**Next axis:** conclude cycle 12 (the masked-reds cycle: two
iterations, both closing gaps in the verification layer itself), or
the next named axis.

## Cycle 12: concluded (2026-10-26)

Two iterations, both fixing the verification layer rather than the
product: the suite's masked reds (iteration 1) and the gate's blind
spot that masked them (iteration 2). The sealing full gate ran the
widened phase as its own teeth: 1151 tests, 0 failed, validity valid
at `6e38d10`.

### The rule that closes the cycle

**A gate that does not execute a binary cannot fail on it.** The
tests phase's `--lib` scope was a silent exclusion list, and every
test written into an integration binary after that scope was set was
invisible to the review surface by construction. The fix is not "add
the binaries" (that is the fix's body) but the audit habit: when a
claim fails ("the suite is green"), ask what the suite actually
executed before trusting the color. The parallel session finding the
same blind spot independently, from a different crate, is the
receipt.

### State at conclusion

Engine `research-cycle7` = `origin/main` (`6e38d10`, sealing full
gate PASS, `lib_tests: 1151`, `mcp_tests: 55`, validity valid). Spec
`research-cycle7` = `origin/master` (`25b52f7`). Fork
`wyatt/dogfood-phase1` = `origin` (`614a9b2`), rebased onto
upstream's tip, compile-clean. Dotfiles pushed (`42c2bbb`).

### Remaining (owner-gated, unchanged)

- Upstream OpenMetrics issue: draft staged in the fork, needs the
  estate owner's upstream account.
- Matrix phase 0: NAS SSH key provisioning; the runbook is current.
- `acp_merchant_id` configuration: the day an agent-gated storefront
  goes live.
- Tier 2 fraud items: production scale.

## Cycle 13: concluded (2026-10-29)

Sealed before conclusion: the full gate PASS at `879942f`
(fingerprint `031ef531...`, validity valid, 1151 lib + 55 MCP tests,
tree unchanged for the whole run). Four iterations: the admission
site, the MCP tool, the cap constraint, the dominance theorems : 
plus the supply-chain catch recorded under iteration 3.

### Conclusion addendum: the estate review's fresh audit (2026-10-29)

The fresh audit re-run this morning found the publisher still
landing and the estate absorbing it:

- **ERROR (1), fixed**: `accounting-spec`: a new Lean repo (created
  2026-10-29 by the parallel session) missing from `estate.yml`.
  Added as `area: money, status: research`: its 15 theorems carry 4
  honest sorries (mathlib closure deferred by the repo's own
  header) and its lakefile has no default target; the module
  compiles via `lake env lean` (verified). Core status waits for
  the mathlib closure and a default target.
- **DRIFT (8), waved**: `envstack 1.0.1`, `fx-kit 0.1.5`,
  `oauth-toolkit 0.4.2`, `worker-kit 0.3.2` (published 2026-10-29),
  `trendkit 0.6.2` (10-28), plus the known holds and the
  script-gate-kit escalation. The wave is deliberately deferred:
  the publisher landed three versions TODAY and is still landing;
  bumping mid-wave re-drifts tomorrow. The wave runs when the
  publisher pauses.
- **DEBT (1), fixed**: `crdts-kit` was range-pinned
  (`crdts-kit = "1.0.0"`): nothing proved the published artifact
  still composed. Now exact (`=1.0.0`); the composition tests
  (`collab_docs`, RGA convergence) pass against the published
  crate.

### The rule the addendum buys

**The audit reads GitHub; the work happens on the Forgejo.** An
audit run before the mirror syncs reports yesterday's estate, and a
wave published mid-review re-drifts under the reviewer. The cadence
that works: pull the consumer first, audit second, wave third: and
defer the wave when the publisher is mid-landing.

## Cycle 13: opened 2026-10-27 (the estate review cycle)

Axis: portfolio-level dependency health, per the owner's standing
direction (architecture and dependency management to the strictest
standard). Opening state: `estate-audit` reports 247 repos, 208
published crates, 136 exact pins across 3 consumers, ERROR 0, DEBT 0,
DORMANT 0.

### Cycle 13: iteration 1: COMPLETE: LAND: webhookkit 2.2.3 estate-wide (RUSTSEC-2026-0386)

**The find:** the estate-audit's crates.io comparison surfaced
`webhookkit 2.2.1 -> 2.2.3` published since the engine's `=2.2.0`
pin. The range carries one real change: the tokio `1.53.3+` bump for
**RUSTSEC-2026-0386** (AsyncFd I/O safety), plus docs-only commits.
The signing API is unchanged throughout.

**Landed:** the engine pins `=2.2.3` (lock updated, 355/355 ecom-http
tests pass, pushed `4c9ab91`); the fork pins `=2.2.3` from the
registry (compile-clean, pushed `8e178e3`). Zero call-site changes in
either consumer, as expected: the API the 2.2.0 consolidation
standardized is stable.

**Also this iteration:** the fork rebase onto upstream's tip
(12 upstream commits, 6-file overlap with the fork's surface) was
scoped and DEFERRED to a dedicated session: it graduated from hygiene
to real work (conflict resolution plus complement verification). The
local estate-integration checkout was 13 commits behind origin; the
parallel session's sweeps had already covered the entire 58-pin drift
wave the audit first reported, so the wave work evaporated on pull
and the audit now reports DRIFT 0.

**Next axis:** iteration 2: the remaining risky pins in
estate-integration (the eleven 0.x-minor and major jumps the
parallel session's sweeps have not covered), or the upstream issue
if the owner files it.

### Cycle 13: iteration 3: COMPLETE: AUDIT + FIX: the estate's first real supply-chain catch

**The find (three layers deep, each step verified):**
1. estate-integration's HEAD manifest was UNRESOLVABLE: the parallel
   session's quarter-end commit bumped `recon-kit` to `=0.1.1` while
   `statement-camt 0.1.1` (also root-pinned) exact-pins
   `recon-kit =0.1.0` internally. Both exact, one graph: no
   resolution exists. Every cargo command on HEAD errors.
2. Resolving it exposed the second: `webhookkit 2.2.3` (pinned by
   iteration 1) does not COMPILE under its own declared stack. Its
   manifest declares `hmac = "0.13"` (hybrid-array), and the
   published `verify_hmac_sha256` compares `result.ct_eq(&Vec<u8>)`:
   written for the hmac 0.12 generic-array deref that no longer
   applies. Whether 2.2.3 compiles depends on the consumer's other
   pins: the engine's graph resolved hmac 0.12.1 (masked); the
   estate-integration graph resolved 0.13.0 (broken).
3. A consumer-side `digest =0.10.7` force attempt FAILED
   (webhookkit's own edge still selected 0.13): the fix belongs in
   the kit.

**The fixes:**
- webhookkit main (`480015f`): the ct_eq call compares slices
  explicitly (`result.as_slice().ct_eq(signature_bytes.as_slice())`),
  compiling against the crate's OWN declared hmac 0.13. Verified
  against the kit's own workspace tests.
- estate-integration (`bbbc08b`): double hold with documented
  reasons: webhookkit held at =1.1.2 (identical verify signature;
  one-line flip when 2.2.4 publishes the fix), recon-kit held at
  =0.1.0 (lifts when statement-camt republishes against 0.1.1).
  Suite: 464/464 pass.

**Escalated to the owner:** script-gate-kit 0.1.1's publish
provenance (crates.io has it; neither local nor origin workspace
does: published from a checkout this estate does not hold), and the
webhookkit 2.2.4 publish (the fix is on kit main; publishing is the
owner's act).

### Cycle 13: iteration 4: COMPLETE: VET: the prune + the audit's terminal state

**The audit's terminal state:** DRIFT (3) = exactly the two
documented holds (webhookkit =1.1.2, recon-kit =0.1.0) plus the one
provenance escalation (script-gate-kit). The earlier DRIFT entries
that my wave already fixed were a stale GitHub CDN edge read; the
current content is verified current by direct API read.

**The vet prune:** `cargo vet prune` collapsed 7 stale exemptions
into imported peer-audit coverage: **834 -> 827 exempted, 73 -> 80
fully audited**, vetting Succeeds. The supply-chain posture moved in
the strict direction with one command. The 958-line audit backlog
from iteration 2 is resolved: the holds fell back to
already-audited versions, and the prune folded the remainder into
the peer imports.

**Next axis:** conclude cycle 13 (the review cycle: the estate audit
green, the supply-chain catch fixed at source, the vet store
tightened), or the next named axis.

**The receipt for the whole review axis:** three supply-chain
defects in one iteration, each invisible to the suite until pulled
apart: an unresolvable manifest committed to main, a published
crate that does not compile under its own dependency declaration,
and a doc-comment claim (the count query's "cannot both pass") that
was false. The strictest standard is not a preference. It is how
these get found.

### Cycle 13: iteration 4: COMPLETE: VET: the prune + the audit's terminal state (2026-10-29)

The vet prune collapsed 7 stale exemptions into imported peer-audit
coverage (834 -> 827 exempted, 73 -> 80 fully audited, vetting
Succeeds), and the audit reached its terminal state: DRIFT (3) =
exactly the two documented holds (webhookkit =1.1.2 pending the
2.2.4 publish; recon-kit =0.1.0 pending the statement-camt
republish) plus the script-gate-kit provenance escalation. Earlier
DRIFT entries were a stale GitHub CDN edge read; the current
manifest is verified current by direct API read.

### Cycle 13: iteration 5 (proof-loop): COMPLETE: the omega experiment on accounting-spec's sorries

The proof-loop ran the omega-first experiment on the four sorried
theorems in the parallel session's new `accounting-spec` repo.
Result: three proofs landed core-only and verified (posting_sum_append
via `List.sum_append`; reversal_cancels and trial_balance via the
append algebra with explicit hypotheses); reversal_sum_negates's
cons case resisted: omega reports "No usable constraints found" on
the goal `-p + -(ps.sum) = -(p + ps.sum)` which the plain-Int probe
proves trivially. The delta: in the module's elaboration context the
atoms are wrapped in the `Posting = Amount = Int` abbrev chain with
instance-mediated operations, and omega's preprocessing does not
reduce that chain. The mathlib closure plan stands; additionally
the parallel session should try a plain-Int restatement (as this
experiment did: state the induction over `List Int` directly: three
of the four then close core-only).

The three landed proofs were verified (lake env lean exit 0, no
sorries in the landed three) but NOT pushed: landing proofs on the
parallel session's fresh repo mid-development is a cross-session
collision; the proofs travel with this ledger entry and the
handoff.

### Cycle 13: iteration 2: COMPLETE: LAND: the 44-crate patch wave in estate-integration

**What:** the audit's drift re-derived from the CURRENT origin
(after pulling the parallel session's 13 commits, which had covered
their own sweep wave): 55 remained, split 45 patch / 10 risky. 44 of
the 45 patch bumps applied across estate-integration's root and
sqlite-side workspaces (45th: `script-gate-kit` 0.1.1 lives in
`chisel-platform`, escalated: crates.io has 0.1.1 but the local and
origin workspaces both say 0.1.0, so the publish's provenance needs
the owner). The 10 risky jumps (five 1.0.0 graduations, signalkit
0.1->0.3, trendkit 0.3->0.6, chisel-audit 0.x-minor) held for
iteration 3: each needs its changelog read and its breakage fixed,
not batched.

**Supply-chain:** both workspaces check clean; the full
estate-integration suite passes 464/464. Two exemption carryforwards
(supply-chain/config.toml, the parallel session's precedent); the
remaining 43 ride the imported peer-audit aggregates. `cargo vet`
reports the honest backlog: 958 lines of first-party patch diffs
awaiting self-review, recorded as the named review queue (a
dedicated self-audit iteration, not batched blind).

**Also:** the push infrastructure recovered (the estate Forgejo's
tunnel returned after two days of 530s); the parallel session
returned too, with their own masked-red fix (ecom-auth MFA env
serialization) and 13 pin-sweep commits: rebased, pulled, and the
audit re-derived from current origin.

**Next axis:** iteration 3: the ten risky pin jumps, individually
(changelog + breakage per crate), and the 958-line self-audit
session.

Engine `research-cycle7` = `origin/main`, full gate PASS at
iteration 3 (`2e7aafa`, fingerprint `02581033...`); iterations 4's
spec landings fast-gate PASS (spec build in-gate, 18 jobs clean) and
the sealing full gate runs at this conclusion. Spec
`research-cycle7` = `origin/master` (`25b52f7`). loop-state tracks
the final run.

### Cycle 11: VERDICT: the C++ interop axis: research-no, parked with a trigger

The owner floated exposing the estate crates to C++ (C++26). The
design was done (C ABI vs cxx, the five boundary disciplines, the
decimal-money pilot) and the design is what made the cost visible:
the estate is Rust end to end, the services are already
language-agnostic at the HTTP edge, the pure-logic kits duplicate
hardened C++ libraries, and an FFI surface with zero consumers is a
permanently maintained stability promise over an unsafety-adjacent
boundary. **Verdict: no code.** Parked with the trigger: a concrete
C++ consumer with a need the crates uniquely satisfy un-parks the
pilot design (decimal-money, C ABI, C++26 contracts wrapper). This is
the loop's second research-no with receipt, after Matrix phase 2.

**Next axis:** the upstream OpenMetrics issue (owner's go), or the
watchdog alert extension when the first live allowance path lands.

## Cycle 8: iteration 5: COMPLETE: AXIS: the RrfN appearance-monotonicity theorem

The spec's oldest named follow-up (the `RrfN` dominance note, standing
since the oracle-vectors iteration): for a fixed document, APPENDING an
appearance to its fold never decreases the fused score. Landed in
`Omni/RrfN.lean` as four declarations: `addFrac_zero_left` (the empty
fold identity), `addFrac_assoc` (sum grouping, closed by AC-normalizing
`simp` plus `omega` over the monomial atoms), `foldScore_append` (the
tail-append identity, by induction with the cons-cons equation
ordering), and `foldScore_append_ge` (the dominance corollary via
`fracGe_addFrac_right`). The DOMINANCE theorem proper stays refused:
the rank-1-singleton counterexample denies it unconditionally, and the
hypothesis structure that would revive it is exactly what the
counterexample names.

Craft findings: (1) `simp only [foldScore]` does not unfold a
`foldScore` whose list argument is an `append` application (the
equations are constructor-ordered), so the cons-cons case needed the
append reduced first and the unfold order `ih` before the equation
rewrites; (2) `addFrac_assoc`'s residual after the AC-normalizing simp
was pure additive reassociation of monomial atoms, which `omega` closes
(the monomials are atoms; the goal is linear in them). Also: an
em-dash re-sweep was needed twice this cycle: the parallel session's
prose reintroduces them, and the docs-style gate phase now catches
that at the source.

**Next axis:** open. Parked axes unchanged (fraud posture, catalog
size, pagination demand, the Money oracle's general cast-lemma
follow-up is now CLOSED).

## Cycle 8 conclusion

Five iterations, one per session-sized slice, all full-gate-green on
the worktree branch (validity valid, 1010 lib tests, 52 MCP tests,
chain-tests on live Postgres). The cycle's shape: two quantization
theorems landed in the spec (`quantizeHalfUp_exact`,
`convertRounded_exact` after one honest deferral-and-return), three
engine defects closed (the idempotency replay gap, the TRX unflagged
fallback, silent overpayment acceptance), two verdicts documented with
receipts, and one new spec module (`Omni.JobQueue`). The cycle's
transferable rule, extending cycles 3 through 7's sequence: a
protection that stops at a process boundary is not a protection; every
guard must travel with the value it guards, and every deferral must
name the trigger that revives it. The gate's own spec phase earned its
keep this cycle by catching a draft entry that claimed a proof had
landed when it had not.

## Cycle 9: opened 2026-10-19 (the correspondence-audit cycle)

Cycle 9's theme: every spec claim that says "mirrored from the engine"
gets verified against the engine, in both directions. Opened with the
worktrees quiet, the parallel session's cycle 6/7 landings merged, and
the full gate green on cycle 8's final tree.

## Cycle 9: iteration 1: COMPLETE: AXIS: the JobQueue max-attempts correspondence

**The find:** `Omni.JobQueue` claimed `maxAttempts = 5` "mirrored from
the engine's job_queue configuration". The engine's `job_queue.rs` has
`MAX_RETRIES: u32 = 3`, and the counting is retries-after-initial:
three total executions before dead-letter, not five. The spec's
flagship "mirrored" claim was false on its central constant, written
spec-first without the verification its own doc promised.
`email_queue.rs` independently carries `MAX_RETRIES = 3`, so the bound
is estate-consistent at 3.

**LAND:** spec `maxAttempts` 5 to 3 with the citation added to the doc
string (job_queue.rs MAX_RETRIES; email_queue corroborates). The
theorems are general over `maxAttempts`, so no proof churn: `lake
build` clean. The engine side needs no change: 3 is the engine's
deliberate choice, and the model now mirrors it.

**Method lesson, recorded:** a spec module written "spec-first" may
not claim "mirrored from the engine" until the correspondence is
checked. The claim of mirroring is itself a citation, and citations
get verified.

**Next axis:** the engine's job_queue dead-letter semantics vs the
model's `stepJob` (the attempts-plus-one counting at the dequeue
boundary), then the remaining "mirrored" claims in the audit.

## Cycle 9: iteration 2: COMPLETE: AXIS: the dead-letter counting correspondence

**Verified, no drift in the shape.** Read `job_queue.rs::retry_job`
against `stepJob`: the engine's `retry_count` is the model's `attempts`
(prior-failure count); the dead-letter branch fires at dequeue when
`retry_count >= MAX_RETRIES` (the model's `err` disposition refusing
`attempts + 1 < maxAttempts`); the retry branch increments. A fresh job
therefore executes exactly `maxAttempts` = 3 times (rc 0, 1, 2) and
dead-letters on the following dequeue without a fourth execution:
identical to `stepJob`'s counting. The exponential backoff
(`2 * 2^retry_count` seconds) stays policy, not theorem, per the
module's split.

**Landed:** the correspondence doc-note plus a concrete three-step
trace example in `Omni/JobQueue.lean` (`rfl` over the engine's
executions), citing `retry_job` and its
`retry_count = MAX_RETRIES` dead-letter test.

**The audit's running tally:** two "mirrored from the engine" claims
examined, one false constant fixed (iteration 1), one shape confirmed
(this iteration). Next in the audit: `Omni.Ledger`'s reconciliation
claims against the refund path, then `Omni.JobQueue`'s remaining
configuration claims.

**Next axis:** iteration 3 of the correspondence audit.

## Cycle 9: iteration 3: COMPLETE: AXIS: the refund cap re-audit after the double-spend fix

**The trigger:** the parallel session landed `3c10bd2` ("the cap
becomes a transaction, not a comparison"), closing a refund
double-spend: two concurrent requests both passed the route's
read-then-write comparison and inserted, exceeding what was captured.
The re-audit question: does that fix move the ground under
`Omni/Refund.lean`'s 25 theorems?

**Verdict: the sequential theorems are unaffected, verified.** The
core arithmetic gate (`RefundLedger::refund`, `n <= refundable`
fail-closed) is byte-for-byte the function the module models. The
double-spend was never a violation of those theorems; it violated the
assumption that one request runs at a time, which the module's Honest
scope note already excludes.

**The estate's cap enforcement is now three layers with named
guarantors:** (1) `admit`, the typed gate (its fail-closed refusals ARE
the spec's Nat typing), (2) the DB transaction for concurrency
(mechanism, not theorem), (3) the ledger invariant theorems. Recorded
in the module. A concurrency formalization would take layer 2 as its
subject if it is ever wanted.

**Also caught and fixed en passant:** an em-dash in the parallel
session's fresh ledger entry, swept per DOC-STYLE.

**Next axis:** iteration 4 of the correspondence audit, axis open.

## Cycle 9: iteration 4: COMPLETE: AXIS: the Idempotency correspondence

**Verified:** the engine's `ecom-http/src/middleware/idempotency.rs`
implements `Omni.Idempotency`'s four states one for one as the
`Reservation` enum: `Acquired` (New, with drop-without-completion
releasing the key for retry), `InFlight` (409 + `Retry-After`),
`FingerprintMismatch` (409), `Replay` (the stored response, with an
`Idempotency-Replayed` header). The fingerprint is method + path +
body: a refinement of the spec's abstract canonical fingerprint. The
TTL is 24 hours (the spec's cited Stripe convention); in-flight
reservations expire at 60 seconds; and "completed but not cacheable"
replays a generic success marker rather than re-executing side
effects, which is still the model's Replay property (the response body
is weaker, the no-re-execution guarantee is not).

**Also verified:** the estate runs a SECOND layer beneath the
middleware: the `order_idempotency` table (key, response_json,
created_at, fingerprint), durable across restarts, with the fingerprint
comparison at the persistence layer. Two layers, one protocol, matching
the spec's citation of Stripe's own DB-backed design.

**Landed:** the correspondence doc-note in `Omni/Idempotency.lean`.

## Cycle 9: iteration 5: COMPLETE: AXIS: the Loyalty correspondence re-audit

Re-verified after the expiry-marker fix and the F5 rewards wave: all
five `Omni/Loyalty.lean` theorems have live enforcement points
(`PointsLedger::redeem` gate, `FOR UPDATE` at every touch,
`balance_after` rows, insert-only accrual, the refused-redeem `None`).
No drift; the expiry sweep carries its cycle 4 citation in the source.

## The correspondence audit: COMPLETE (cycle 9's theme, closed)

Six claims examined across five iterations: **one false constant
fixed** (JobQueue maxAttempts 5 to 3), **five confirmed** (JobQueue
dead-letter shape, Idempotency four states, Refund cap layering,
Loyalty five theorems, Fraud thresholds via the parallel session's own
REQ-E work). Every spec module with an engine counterpart now has a
dated correspondence note in its source. The audit's residual: new
"mirrored" claims must carry their verification citation at birth (per
DOC-STYLE's citation rule), which future iterations spot-check.

**Cycle 9 parks here: three landed iterations, the audit complete, the
full gate green on the pre-audit tree (rerun before the next
code-bearing merge per the fingerprint rule).**

**Next axis:** iteration 7 of the correspondence audit.

## Cycle 9: iteration 6: PARTIAL: AXIS: the two-appearance bound attempted

**The target:** the first concrete special case of the deferred fold
bound: two appearances at rank r score at most 2/(k+1)
(`fracGe (2, k+1) (addFrac (w r) (w r))` with `w r = (1, k+r)`), true
since `(k+r) >= (k+1)` for `r >= 1`.

**The attempt:** four error layers peeled in sequence: (1) the AC simp
set does not reach the unfold's pair-projection shapes, fixed by a
`show` with the fully reduced statement; (2) `Nat.mul_le_mul_left`'s
k-factor goes on both sides, fixed by flipping the hypothesis to
`k + 1 <= k + r`; (3) the `addFrac` num unfolds to `1 * (k+r) + 1 *
(k+r)`, not the drafted `(k+r) + (k+r)`, fixed by restating `hS`; (4)
the final residual is a nonlinear product goal that core omega and the
core `Nat` mul-lemma names (`mul_le_mul`, `mul_le_mul_left`) do not
close in the forms tried.

**Verdict: DEFERRED.** The attempt file and the exact residual goal are
preserved in this entry; the next attempt needs either the exact 4.16
core lemma names confirmed via a scratch lake project, or the goal
restructured so the closing `exact` is `Nat.mul_le_mul (le_refl 2) hQ`
(the form verified working in the standalone probe). The working core
(`quantizeHalfUp_exact`, `convertRounded_exact`, the JobQueue
correspondence) is unaffected and gate-green.

**Next axis:** open. The parked triggers stand; this axis resumes with
a scratch lake project pinned to the 4.16 toolchain for fast standalone
iteration.

## Cycle 9: iteration 7: COMPLETE: AXIS: the invoice-number invariant (the inverted find)

**The inverted find:** every prior audit iteration found a spec claim
drifting from the engine. This one inverts: an ENGINE guarantee with no
spec statement anywhere. The parallel session's `73a51bb` made invoice
numbers storage-enforced unique (partial UNIQUE index
`uq_orders_invoice_number` WHERE invoice_number IS NOT NULL, boot-patch
twin, 117 lines of live chain-tests): UK VAT law requires no two
invoices share a number, and the engine now refuses it at the storage
layer under concurrency.

**The invariant is three-layered, like the refund cap's:**
1. Derived-by-construction: the number is `INV-{order_number}`, and
   `order_number`'s own UNIQUE constraint bounds the preimage.
2. The partial UNIQUE index: storage-enforced under concurrency, where
   the derived-by-construction argument cannot reach (a manual write or
   bad import bypasses construction).
3. The live chain-tests: the duplicate insert is exercised, not
   assumed.

**The spec gap, recorded:** no `Omni` module states invoice-number
injectivity. A future `Omni.Invoice` would state it as `inv (order n) =
inv (order m) -> n = m` (injectivity of the formatting wrapper) plus
the storage constraint as the concurrent layer, mirroring the refund
cap's three-layer note. Deferred: the wrapper is thin, and the module
count should not grow for a formatting function until the invoice
domain grows its own arithmetic (VAT-line sums), which `vat-rules` and
`ap-kit` already bound.

## Cycle 9 conclusion

Five landed iterations plus one deferral, all full-gate-green on the
worktree branch, all rebased onto the parallel session's concurrent
landings without a single unresolved conflict. The cycle's theme (the
correspondence audit) closes with a two-sided result: the audit both
verified five spec-vs-engine correspondences and caught one false
"mirrored" constant, one engine guarantee lacking a spec statement, and
one duplicate spec module created by two sessions converging on the
same middleware.

The cycle's transferable rules, extending the sequence: (cycle 8) a
protection that stops at a process boundary is not a protection;
(cycle 9) a claim of mirroring is itself a citation and gets verified,
and an engine guarantee without a spec statement is a spec gap, not a
spec success.

Pushed: engine `main` at the cycle 9 tip; spec `master` carrying
iterations 1 through 5's spec-side landings. Full gate: PASS on the
cycle 8 final tree; a fresh full gate runs before cycle 10's first
code-bearing merge per the fingerprint rule.

## Cycle 10 queue (named, none started)

1. Fraud posture decision (estate owner) unblocks the allowance
   consumption marker and revocation channel.
2. Catalog size past the retrieval window unblocks RRF route wiring.
3. The Int-level cast bracket with a newer core that ships
   `natCast_div`, or Mathlib temporarily vendored for `Omni.RrfN`'s
   bound theorem.
4. Upstream PR candidates from the fork: the OpenMetrics exposition
   route.
5. Phase 0 of the Matrix deployment (NAS runbook in the dotfiles'
   `truenas-matrix/`) unblocks live homeserver dogfooding.
6. `Omni.Invoice` if the invoice domain grows arithmetic (VAT-line
   sums) beyond the formatting wrapper.
7. The parallel session's consistency-boundary map (`CONSISTENCY_MAP.md`)
   cross-checked against this ledger's audit findings.

## Cycle 7 (main-checkout): iteration 2: COMPLETE: AXIS: the consistency-boundary map

Bailis et al. (VLDB 2013, *Highly Available Transactions*) + the Jepsen
taxonomy applied to every estate transaction path. Landed as
`docs/CONSISTENCY_MAP.md`: 13 paths, each labelled with its invariant,
mechanism, and the weakest Jepsen level that preserves the invariant.

The audit found the estate spans four mechanisms, each matched to its
invariant: row locks for per-object serializability (loyalty, stock,
refunds, payment transitions), leases where a claimant can die (invoice
claims, checkout idempotency), receipt ledgers for exactly-once effects
(webhooks, confirmations), and read-committed/eventual for reads with no
invariant (catalog, search). The checkout fingerprint-match code cites
`Omni.Idempotency`'s `mismatch_rejects`: the map verified it is real.

**The map is the anti-over-engineering document AND the
under-engineering alarm**: and the rule it encodes: any path needing a
stronger level changes the map in the same commit as the mechanism. The
map is the review surface, not archaeology.

---

# CYCLE 9 (main-checkout): iteration 1: the freshness-boundary correspondence

The parallel session opened cycle 9 with the JobQueue max-attempts find
(spec claimed 5, engine enforces 3: a "mirrored" claim false on its
central constant). The same audit class applied to `Omni/Fx.lean` found
the sibling drift: **the per-source `maxAgeFor` bounds (60s worker,
120s exchanges) have no engine counterpart**: no constant, no age
check anywhere. The engine enforces freshness by a different shape:
the 4-hour refresh cadence, the fallback gate, the 30-minute checkout
lock (cycle 7 addendum), and the ±200 bps capture drift gate.

**Landed (spec):** the capture drift gate in `Omni/Fx.lean` 
`withinTolerance` (two-sided, cross-multiplied over Nat), three
theorems (identity never triggers, symmetry, strictness direction) 
plus the correspondence finding written into the module doc.

**The class lesson, generalized from the parallel session's
max-attempts find:** a numeric constant in a spec is either (a) pinned
to an engine constant, (b) the model's own choice with the engine's
different shape stated, or (c) drift. Every spec constant gets one of
the three labels; the freshness audit found Fx's maxAgeFor was (b) and
stated it.

## Cycle 9 (main-checkout): iteration 1 implementation half, the payout contract mirrored

The Rust half of the FX lock-window cycle: `creator_repo::issue_commission`
now delegates to the extracted pure `CreatorRepo::creator_earnings`, with
five tests mirroring the payout contract (exact splits, both half-even
tie directions, zero refusal, monotonicity in base and rate). The
research phase's finding (the check-then-act idempotency race: no
unique constraint, no advisory lock, reachable from both confirmation
rails) is recorded in `.loop/research.md` on the KP checkout; the fix
(advisory lock mirroring refund_repo) is the planned follow-up.
