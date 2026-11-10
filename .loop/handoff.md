# Handoff: proof-loop iteration 1 (the cycle 13 seal + estate review triage)

Loop stopped: goal achieved. Date: 2026-10-29.

## Phase states

| Phase | State | Evidence |
|---|---|---|
| plan | done | `.loop/plan.md`; revised once when research invalidated the prove-claims |
| research | done | `.loop/research.md`: the seal verified from artifacts (gate log exit 0, loop-state valid at `879942f`); the fresh audit's ERROR (accounting-spec unmanifested), DRIFT 8, DEBT (crdts-kit range pin) — all artifact-cited |
| prove | done | `.loop/prove.md`: `accounting-spec` cloned and verified — compiles via `lake env lean`, 15 theorems with 4 honest sorries (lines 79/88/99/111), lakefile lacks a default target; engine `Omni` spec untouched and sealed |
| implement | done | engineering-standards `7064060`+`9d539f8` (manifest entry) and `7baee74` (schema test + CI wiring); estate-integration `1275d17`→`864b7a8` (crdts-kit exact pin); engine `49d5916` (the cycle 13 conclusion) rebased to `0a8f1cb` over the parallel session's MFA fix |
| test | done | the new schema test (249→251 repos positive, mutation check negative-caught, wired into the estate-audit workflow); estate-integration 464/464; ecom-http 355/355; engineering-standards audit ERROR 0 |
| validate | done | `.loop/validate-1.md`: every acceptance criterion checked against live state; all four repos pushed and synced |

## Artifacts

- `.loop/plan.md`, `.loop/research.md`, `.loop/prove.md`,
  `.loop/validate-1.md`, this file
- engine `0a8f1cb` = `origin/main` (fast gate PASS: 1151+55, validity
  valid; the cycle 13 sealing full gate PASS at `879942f`,
  fingerprint `031ef531...`)
- estate-integration `bbbc08b` = `origin/main` (464/464, vet
  Succeeds: 827 exempted / 80 fully audited)
- engineering-standards `7baee74` = `origin/main` (estate.yml entry,
  `test-estate-yml-schema.py`, workflow wiring)
- webhookkit `480015f` on kit main (the ct_eq slice-compare fix;
  UNPUBLISHED: 2.2.4 publish is the owner's act)
- fork `2905e8b` = `origin` (`wyatt/dogfood-phase1` rebased onto
  upstream's tip, compile-clean)

## Deferred permission-blocked actions

None were blocked by permissions this iteration. The deferred items
are owner-act or publisher-paused:

- **webhookkit 2.2.4 publish**: the ct_eq fix is on kit main
  (`480015f`); crates.io publish is the owner's act. Lifts the
  estate-integration webhookkit hold (=1.1.2) by a one-line pin flip.
- **statement-camt republish** against recon-kit 0.1.1: lifts the
  estate-integration recon-kit hold (=0.1.0).
- **script-gate-kit 0.1.2 provenance**: crates.io has it; neither
  local nor origin workspace does. Needs the owner's publish
  checkout identified.
- **Upstream OpenMetrics issue**: draft staged in the fork
  (`UPSTREAM-ISSUE-openmetrics.md`); the GitHub mirror has issues
  disabled; the estate Forgejo account files it.
- **Matrix phase 0**: NAS SSH key provisioning; the runbook is
  current.
- **`acp_merchant_id` configuration** and **Tier 2 fraud items**:
  product-go and production-scale gated.

## What a future session should pick up first

1. **The DRIFT wave, when the publisher pauses**: at last check, 9
   drifted pins (envstack 1.0.1, fx-kit 0.1.5, oauth-toolkit 0.4.2,
   worker-kit 0.3.2, trendkit 0.6.2, plus the two holds). Re-derive
   with `estate-audit` from a pulled consumer, split patch/risky as
   cycle 13 did (wave script pattern:
   `/tmp/opencode/apply-wave3.py` if it still exists; otherwise the
   regex + carryforward approach in the iteration 2 commits).
2. **The typed-id CONSUMERS registration**: the audit's own suggested
   fix, one entry each for typed-id-derive and typed-id-new
   (consumers seen: chisel-doc, estate-integration,
   estate-integration@HEAD sqlite-side).
3. **The webhookkit hold flip**: the moment 2.2.4 publishes, flip
   estate-integration's pin per the hold comment and run the
   idempotent_webhook suite.
4. **Then** the standing owner-gated set above.

## The session's transferable rules (recorded in the ledger)

- Found by the lint, not the suite, is still found (the merchant and
  reason bugs were lint-found, not test-found).
- One admission, two front doors: policy orchestration in exactly
  one service function.
- Constraints over checks: schema constraints close races; counts
  are pre-checks.
- Re-audit a deferral's diagnosis before its retry: two "needs
  Mathlib" walls were mis-diagnoses.
- The audit reads GitHub; the work happens on the Forgejo: pull the
  consumer, audit second, wave third — and defer the wave when the
  publisher is mid-landing.
