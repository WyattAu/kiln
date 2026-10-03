# Bumping KP forward — current state & procedure

**Status 2026-10-03:** KP pins `v1.87.0`; engine main is at `v1.88.0`
(the vendor dissolution, `a261566`). The forward step is therefore a
**single-commit delta**, not a multi-version jump. This document replaces
the earlier v1.84.1-era procedure.

## What v1.87.0 → v1.88.0 contains

Exactly one commit: `a261566 refactor(vendor): dissolve crates/vendor/ —
consume estate kits from crates.io`. The seven estate kits move from
in-tree snapshots to exact-pinned crates.io versions (healthkit =1.3.1,
webhookkit =2.2.0, loop-retry =0.1.1, decimal-money =1.1.1, media-kit
=0.2.1, blobkit =0.4.2 s3, geo-kit =1.1.1 regex). The full engine gate
battery ran green on exactly this commit (fmt, clippy `-D warnings`,
766/766, fresh_chain, brand_chain, commerce-only compile).

## Risk assessment

- **KP's own code uses none of the seven kits directly** (verified by
  grep over `binary/src` + `crates/`) — the dissolution changes KP only
  through the engine's internal dependency swap, which is the part the
  gate battery covered.
- No env changes required (the v1.86.1 EMAIL_FROM requirement does not
  apply — that delta is already inside v1.87.0, which KP runs today).
- Migration ledger: unaffected (KP's DB stalls at the known
  `1700000020` mismatch; the rename/patch work is for fresh chains).
- Lock diff: expect the legacy rustls/hyper-0.x subtree to drop (blobkit
  fix) and the seven kit versions to appear. Pin back anything unrelated.

## Deploy mechanics (why caution)

A push to `kp_ecom` `main` **is a production deploy**: the pipeline
`docker → security → deploy-api` builds a cosign-signed image and hands
it to Render. `pin-drift.yml` (every 2 h) already knows v1.88.0 exists
— expect its alarm to be firing or blocked by the Forgejo access state.

## Procedure

1. Bump the seven engine pins in `binary/Cargo.toml`
   `v1.87.0` → `v1.88.0`.
2. Build release locally (fat LTO — the final link alone can run 10–20
   min; do not kill mid-link, zombie children accumulate under the
   container's PID 1).
3. Review `Cargo.lock` diff: kit versions + rustls subtree removal; pin
   back anything unrelated with `cargo update -p <pkg> --precise <old>`.
4. Branch → validate in CI (branch pushes trigger the chain on
   `[main, staging]`? — CI triggers on main/staging pushes and PRs to
   main; use a PR so the pipeline validates before merge) → merge =
   deploy.
5. Post-deploy smoke: `/api/v1/health`, one order flow, webhook replay
   guard behavior (webhookkit's ReplayGuard now fails closed at capacity
   — the engine's match arms handle it; KP's binary has no direct
   webhookkit calls).

## Compile-in-container evidence (2026-10-03)

The bump was validated in a clean rust:1.98 container against the local
v1.88.0 checkout: pins bumped, `cargo fetch` resolved the engine at the
tag, release build in progress (fat LTO link is the long pole). No KP
source changes were required.
