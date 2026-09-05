# Engine Release Train

Versioning and compatibility policy for `ecom-engine` as consumed by
brand repositories via git tags.

## Cadence

- **Monthly minor release train** (`v1.X.0`): features, new endpoints,
  gates. Cut from `main` at the start of each month.
- **Patch releases** (`v1.X.Y`): bugfixes and security backports, cut on
  demand from the current minor line.
- **No force-moved tags, ever.** Tags are immutable once pushed; a broken
  tag gets a `.Y+1` fix instead.

## Compatibility contract

1. **`/auth/*` response shapes, cookie names, CSRF semantics are frozen**
   across minors. Changing them requires a coordinated major (`v2.0.0`)
   with all brands migrated first.
2. **Public (non-admin) API paths are additive within a minor.** The
   golden contract tests (`ecom-http::openapi::contract`) fail CI if a
   public path is removed/renamed or an auth response shape changes.
3. **Database migrations are additive only.** New enum values are OK
   (enums are `#[non_exhaustive]`); renames and type changes are not.
4. **Brand names never appear in engine code.** Tenancy knobs come from
   `BrandConfig` + `TEST_EMAIL_DOMAINS` / `LOCAL_UTC_OFFSET_HOURS`
   (see `ecom-core::tenancy`).

## Tag lanes

KP's `v1.54.2x` tags are a transitional brand lane cut from `main` after
the v1.58.x line existed (same code, lower numbers — exact pins, so
functionally safe but non-monotonic). **The next KP pin lands on the
main sequence (`v1.59+`)** and the v1.54 lane retires. Do not cut new
parallel lanes: all brands consume one monotonic release train.

## Brand upgrade checklist

1. Read the tag notes for `COMPAT NOTE` entries (e.g. v1.58.0 requires
   `TEST_EMAIL_DOMAINS` on deployments relying on brand-domain exclusion).
2. Set any new env vars in the deployment platform FIRST.
3. Bump the pin (`binary/Cargo.toml`), run `cargo update --workspace`,
   build, run the brand's e2e.
4. Deploy; verify `/health` + one revenue/admin surface.

`scripts/lint-engine-pin.sh` (brand repos) fails CI when the pin drifts
behind the current tag by more than one minor line.

## Cutting a release

1. `cargo fmt --all && cargo clippy --workspace -- -D warnings`
2. `cargo nextest run --workspace --lib --locked` — green required.
3. Tag: `git tag vX.Y.Z -m "summary"`; push `main` + the tag.
4. Record any deployment-actionable notes (env vars, migrations) in the
   tag message under `COMPAT NOTE:`.
