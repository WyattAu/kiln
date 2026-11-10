# Prove: iteration 1 — the new formal artifact verified

Date: 2026-10-29. Artifact: `WyattAu/accounting-spec` (the ERROR
finding: created 2026-10-29, missing from `estate.yml`). Cloned
shallow to `/tmp/opencode/accounting-spec` (kept out of the dev tree:
the repo is the parallel session's active work and the tree flaps).

## Verification results

- **Module compiles**: `lake env lean src/Accounting.lean` exits 0.
- **Proof state**: 15 theorems/lemmas in `src/Accounting.lean`; **4
  carry `sorry`** (lines 79, 88, 99, 111 — the conservation algebra,
  stated and believed, mathlib closure deferred by the repo's own
  header). The sorries are honestly declared in the module docs, not
  hidden.
- **Packaging defect**: `lakefile.toml` declares only `name` and
  `version` — no default lib target. `lake build` says "Nothing to
  build" and warns Lake will make this an error. The module builds
  only via `lake env lean` on the file.
- **Scope**: the module specs amounts-as-minor-unit integers, posting
  conservation (debits = credits), the accounting equation as a
  per-currency runtime check, and aging buckets — the formal twin of
  the estate's `ledger-kit`/`ledger-pg` line. SHA-256 collision
  resistance is declared a trusted axiom; the Rust mapping is by
  review, not extraction (both stated in the module header).

## Implication for the implement phase

The manifest entry (`estate.yml`) should carry:
- `area: money` (the accounting/ledger family),
- `status: research` — NOT core: 4 sorried theorems of 15 and no
  default build target fail the estate's no-sorry Lean standard
  (the proof-loop's own rule) until mathlib closure lands,
- notes citing the honest sorries and the packaging gap, so the
  next reviewer does not re-derive this.

The repo's own docs already promise the mathlib closure; the
manifest entry should hold them to it rather than certify a
sorry-state as core.

## No Lean deltas in this repo this iteration

The engine's sealed spec (`Omni`) is untouched by the plan; the
PROVE-phase work here is verification of a foreign formal artifact,
which the implement phase's manifest entry will cite.
