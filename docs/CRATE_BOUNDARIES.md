# Crate boundaries & feature matrix

How the engine composes for different brands without dragging every
vertical into every binary. Rules + the matrix both brand binaries and
CI enforce.

## Rule: verticals compile out, never just runtime-gated

Food-ops code (`courier`, `dispatch`, `rider` routes; `TcnDriver`;
`TempMonitor`; `DispatchStrategy`; `commission::split` from
`ops-vendor`) must live behind cargo features — not only the
`BrandConfig` runtime gates. Runtime gates stay (a binary CAN ship
everything and switch per deployment), but a commerce brand must be
able to compile the engine with zero `ops-*` object code.

Concretely:
- New `ops-*` usage in `ecom-http`/`ecom-worker` MUST be cfg-gated on
  a named feature, with the dep marked `optional = true`.
- New food-ops route modules get a file-level
  `#![cfg(feature = "delivery")]` (see `realtime.rs` for the pattern)
  and their mounts live in `delivery_routes()`.
- `ecom-db` stays unconditional: the schema is shared (boot patches
  converge every database), and repositories carry no vertical deps.

## Feature matrix

| Feature | Crates | Pulls in | Routes / items | Who enables it |
|---|---|---|---|---|
| (none, core) | ecom-http, ecom-worker | — | all commerce routes, all core workers | every brand |
| `delivery` | ecom-http | ops-devices, ops-dispatch | `/courier/*`, `/admin/dispatch/*`, `/admin/courier/*`, `/locker-sites`, `/rider/*`, TCN driver seam, `door-open` hardware path | food brands (homebite) |
| `marketplace` | ecom-http | ops-vendor | Stripe commission-split ledger | marketplace brands (homebite) |
| `delivery` | ecom-worker | ops-devices, ops-dispatch | `TempMonitor`, `DispatchStrategy` | food brands |
| `marketplace` | ecom-worker | (reserved) | — | marketplace brands |

Defaults: `delivery` + `marketplace` are ON (KP-safe: existing brand
binaries keep compiling unchanged). Commerce-only brands opt out via
`default-features = false` plus an explicit list.

## CI boundary proof

`feat-boundary.yml` builds `ecom-http` + `ecom-worker` with
`--no-default-features` — any un-gated `ops-*` reference fails the
job. The default-feature workspace build proves the compat path.

## Dependency map (direction of travel: leaves → core → http)

```text
ecom-core ──┬── ecom-auth ──┐
            ├── ecom-db ────┤
            ├── ops-vendor ─┤ (marketplace; ecom-core only)
            ├── ops-devices ┤ (delivery; vendors add SDK drivers on top)
            └── ops-dispatch┘ (delivery; PostGIS-gated schema)

ecom-http (integration): everything above, feature-gated per vertical
homebite/kp binaries: pick features + wire AppState + spawn workers
```

`ecom-http` is the ONLY crate allowed to depend across verticals. No
`ops-*` crate may depend on `ecom-http`/`ecom-worker` (would be a
cycle); `ops-vendor` depends on `ecom-core` only. Estate kits are
crates.io leaf dependencies, exact-pinned (`=x.y.z`) in
`[workspace.dependencies]` — upgrade deliberately, don't fork.
