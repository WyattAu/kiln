# Iteration 1 plan: verify the cycle 13 seal and reconcile the ledger

## The single most valuable unit of work

Verify that cycle 13 is actually sealed (the full-gate verdict was
produced but its reconciliation was never landed) and write the cycle
13 conclusion into the ledger. Cycle 13 is the estate-review cycle:
the supply-chain catch (unresolvable manifest, broken published lib),
the webhookkit 2.2.3 estate-wide bump, the fork rebase onto
upstream's tip, and the vet store tightened to 1151 tests / 827
exemptions / 80 fully audited. None of that is recorded as
"concluded" — the ledger's last structural entry is cycle 12's
conclusion, then cycle 13 iterations 1-4 and the estate-review
openings, with no closing section.

## Scope

One pass. Docs-only in the engine repo (`docs/RESEARCH_LOOP.md`).
No code changes: the sealed tree (`879942f`, full-gate PASS,
fingerprint `031ef531...`) must not be altered by this iteration.

## Acceptance criteria per phase

- **research**: the cycle 13 seal is verified from artifacts, not
  memory: gate log shows exit 0 + "tree unchanged" + GATE PASS;
  `docs/loop-state.json` shows `validity: valid`, `failed_phases: []`,
  head `879942f`; `git status` clean at that head. Additionally the
  current origin/main is checked for parallel-session movement before
  any push.
- **prove**: the claimed conclusions hold against reality: DRIFT is
  3-and-all-documented (two holds + one provenance escalation) per a
  fresh `estate-audit` run; webhookkit is `=2.2.3` in the engine,
  `=2.2.3` registry in the fork, and the fix commit `480015f` is on
  webhookkit main; the fork branch sits on upstream's tip with zero
  commits behind.
- **implement**: a `## Cycle 13: concluded` section lands in
  `docs/RESEARCH_LOOP.md` recording the four iterations, the
  supply-chain catch (three defects, each verified), the two holds
  and one escalation with their lift conditions, and the state at
  conclusion. Docs-only: the sealed tree's code is untouched.
- **test**: the fast gate passes (`fmt`, `clippy`, the full
  workspace suite at 1151, inventory, docs-style, spec build). No
  chain-test rerun is required (no code change), but the gate is run
  again if anything but the ledger file changes.
- **validate**: pushed to `origin/main`; `loop-state.json` still
  valid; both worktree remotes in sync; no em-dash in the touched
  file.

## Plan revision after research (2026-10-29)

The fresh estate audit invalidated the prove-claims: DRIFT grew to 8
(three crates published TODAY), a new ERROR appeared
(`accounting-spec`: a repo created this morning, missing from
`estate.yml`), and a DEBT item (`crdts-kit` range-pinned instead of
exact). Revised implement scope, still docs-plus-manifest sized:

- the cycle 13 conclusion entry now ALSO records today's fresh
  findings;
- the ERROR fix: add `accounting-spec` to `estate.yml` (area
  research, status core), committed in engineering-standards;
- the DEBT fix: `crdts-kit = "1.0.0"` -> `crdts-kit = "=1.0.0"` in
  estate-integration;
- the DRIFT (8) wave is explicitly OUT of this iteration: the
  publisher landed three versions today and is still landing; the
  wave runs when the publisher pauses (next iteration).

## What "done" means

The ledger carries a cycle 13 conclusion that a cold reader can
trust: every claim in it cites an artifact (gate log, loop-state,
audit output, commit hashes) that this iteration re-verified. The
loop's next iteration then chooses freely: the dominance
spec-side statement work is complete, so the open axes are the
owner-gated set (upstream issue paste, NAS key, `acp_merchant_id`,
webhookkit 2.2.4 publish, statement-camt republish, Tier 2) or a
newly named axis.

## House rules honored

- Docs-style: no em-dash in the touched Markdown (swept before
  commit).
- The sealed tree is not modified: docs-only commit on top.
- Push only after a local fast-gate PASS, and only after checking
  origin/main for parallel-session movement (fetch before push).
