# Bumping KP to v1.86.1 — Preconditions & Procedure

For the KP agent. The engine is at v1.86.1 (published 2026-10-02);
KP/kp_ecom still pins an older tag. This is what a safe bump requires —
v1.84.1 → v1.86.1 was already executed and verified on homebite
(homebite_mono `a9593f64`), so the procedure is proven; the deltas below
are the ones that can bite.

## Behavioral changes that require env checks

| Change | Requirement | KP action |
|---|---|---|
| `EMAIL_FROM` is now **required** (`ecom-email` tenancy de-branding) | Set `EMAIL_FROM` in the deployment env | KP production sends email — verify the env var exists; boot fails fast if missing (intentional) |
| `EMAIL_FROM_NAME` unset → derives from the sender domain | No action (or set it explicitly) | Cosmetic |
| Fresh-chain migration renames (17900000131/181/122/123/124 → 138/139/140/141/142) | No action for long-lived DBs | KP's DB stalls at the known `1700000020` mismatch anyway — the renamed files never run there; boot patches cover the tables (unchanged) |
| Boot-patch fixes (alert_rules seed, chat index IF NOT EXISTS) | Verify once after first boot | alert_rules: the default low-stock rule seeds ONLY if the table is empty — operator rules are never clobbered |
| Extension pre-flight at boot | No action | Logs a WARN per missing extension; KP's DB has them |

## Additive (no action, available when wanted)

- Kiln ID M2 `/auth` compat surface — unused until KP opts in
- `run_brand_migrations` runner — available if KP wants its own chain
- Metrics middleware mounted — `/api/v1/metrics` (admin-gated)
- `fresh_chain` + `brand_chain` CI gates

## Procedure

1. Confirm `EMAIL_FROM` in the deployment env.
2. Bump the 8 engine pins in kp_ecom's `binary/Cargo.toml` → `v1.86.1`.
3. `cargo build -p <kp-binary>` — review `Cargo.lock` diff: expect the
   legacy rustls/hyper-0.x subtree to drop (blobkit fix) and the seven
   estate crates to version-bump; pin back anything unrelated with
   `cargo update -p <pkg> --precise <old>`.
4. Boot against a scratch copy of the KP database first (or a fresh DB)
   and confirm: chain stalls at the known mismatch (expected), all boot
   patches succeed, health OK.
5. Deploy, then smoke: `/api/v1/health`, login flow, one order flow.

## Known-good reference

homebite_mono `a9593f64` is the executed example of this exact bump
(v1.84.1 → v1.86.1, boot-smoked on pgvector+PostGIS, deployed to
Render, E2E 43/44 after).
