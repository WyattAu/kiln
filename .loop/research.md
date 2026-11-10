# Research: iteration 1 — verify the cycle 13 seal, reconcile the ledger

Date: 2026-10-29. Every finding below was re-derived from artifacts
this iteration, not from session memory.

## Finding 1: the cycle 13 seal is verified green

- Gate log `/tmp/opencode/gate-cycle13-seal.log`: exit 0, "tree
  unchanged for the whole run", "GATE PASS".
- `docs/loop-state.json`: head `879942f`, fingerprint
  `031ef531...`, validity `valid`, `failed_phases: []`, 1151 lib
  tests, 55 MCP tests.
- Worktree: clean at `879942f`; `origin/main` has no
  parallel-session movement (fetch + compare, empty).

## Finding 2: the fresh estate audit has NEW findings (invalidates the plan's prove-claims)

Fresh `estate-audit` (engineering-standards@main, pulled) against
`estate.yml` (248 repos now, +1 since cycle 12):

- **ERROR (1)**: `accounting-spec` — repo exists on GitHub
  (created 2026-10-29, Lean, default branch `main`, pushed 06:00Z
  today), missing from `estate.yml`. Created by the parallel
  session this morning; the manifest lags.
- **DRIFT (8)** (was 3): the publisher is actively landing —
  `envstack 1.0.1`, `fx-kit 0.1.5`, `oauth-toolkit 0.4.2` published
  TODAY (2026-10-29); `trendkit-core/-profile 0.6.2` (10-28);
  `worker-kit 0.3.2` (10-29). Plus the two known deliberate holds
  (`webhookkit =1.1.2`, lifted on the 2.2.4 publish) and the known
  escalation (`script-gate-kit`, provenance).
- **DEBT (1)**: `crdts-kit` — consumed by estate-integration
  (`tests/collab_docs.rs`, RGA convergence) but pinned with a RANGE
  (`crdts-kit = "1.0.0"`, Cargo.toml:155), not an exact `=` pin:
  "nothing proves the published artifact still composes". Fix:
  change to `=1.0.0`.
- repos count grew 247 → 248 (the new accounting-spec repo).

## Plan revision

The plan's prove-claim "DRIFT is 3-and-all-documented" is stale: the
publisher landed a new wave today and created an unmanifested repo.
Revised implement scope for THIS iteration (still docs + manifest +
one-pin, all small):

1. The `## Cycle 13: concluded` entry, recording the seal
  (finding 1) AND today's fresh findings (finding 2).
2. The ERROR fix: add `accounting-spec` to `estate.yml` (area:
   research — it is the Lean accounting-spec repo; status: core —
   born-blocking Tier-A per its family), committing in
   engineering-standards.
3. The DEBT fix: `crdts-kit = "1.0.0"` → `crdts-kit = "=1.0.0"` in
   estate-integration's Cargo.toml, committing there.

The DRIFT (8) wave is deliberately NOT this iteration: the
publisher is actively landing versions (three today); bumping
mid-wave re-drifts tomorrow. The wave runs when the publisher
pauses, next iteration.

## Citations

- gate log: `/tmp/opencode/gate-cycle13-seal.log` (exit 0, PASS)
- `docs/loop-state.json` (head `879942f`, valid)
- estate-audit output this iteration: ERROR accounting-spec;
  DRIFT 8 listed above; DEBT crdts-kit
- `estate.yml` line ~439: the ledger-family notes establishing the
  exact-pin convention
- estate-integration `Cargo.toml:155`: the range pin
  `crdts-kit = "1.0.0"`
