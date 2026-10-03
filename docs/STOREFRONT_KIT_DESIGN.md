# Storefront Kit — Design (pre-implementation)

The missing piece of the multi-brand story: every brand hand-builds its
frontend (homebite: Astro; KP: its own stack), the starter ships **no
frontend at all**, and "any business" onboarding currently stops at a
working API. This kit closes that gap.

## Thesis

A themeable, data-driven storefront — one codebase, zero per-brand
forks — that renders entirely from `BrandConfig` (already served by
`GET /api/v1/tenant/config`) plus the commerce API. QuestHive's Leptos
apps prove the estate has the frontend expertise; Leptos (Rust→WASM+SSR)
also matches the engine's language and lets shared types move into
`ecom-core`, eliminating the client/server contract drift that hand-built
frontends accumulate.

## Why Leptos (and not another Astro clone)

1. **Type sharing** — the storefront consumes generated types from the
   same Rust domain types; a `BrandConfig` field change updates the
   storefront at compile time, not at runtime-discovery.
2. **Estate expertise** — QuestHive ships a 25-route Leptos WASM app in
   production today.
3. **SSR + islands** — SEO-critical pages render server-side (engine
   already serves OpenAPI; add SSR host in the kit binary or as a
   Leptos SSR Axum service), interactive islands hydrate.

## Architecture

```text
storefront-kit/            (new crate, engine workspace or estate repo)
├── src/
│   ├── config.rs          # TenantConfig consumption + CSS-var theming
│   ├── routes/            # catalog / product / cart / checkout / account
│   ├── components/        # header, footer, product-card … (theme-aware)
│   └── ssr.rs             # Axum SSR service (feature-gated)
└── theme/default/         # tokens → CSS custom properties
```

- **Theming**: `brand.theme` (already a 10-step palette + fonts + radius
  in BrandConfig) maps to CSS custom properties at render time. No fork
  per brand — tokens only.
- **Data**: the kit talks to the engine API exclusively (no DB access),
  so it runs anywhere — beside the engine binary, on Render, on Pages.
- **Feature-driven rendering**: `FeatureFlags` from tenant config gates
  routes/widgets (marketplace vs single-store, crypto rail, blog…)
  exactly as the API already does.

## MVP scope (what "done" means for brand #3)

1. Catalog list + product detail + cart + checkout (card rail)
2. Theme-from-config with the starter's palette
3. SSR for catalog/product (SEO), islands for cart
4. `docs/` quickstart: clone kit → point at engine → `brand.toml` → deploy

Explicitly out of MVP: vendor portal, rider console, admin (the engine's
server-rendered UIs cover ops); blog rendering (homebite's Astro blog
remains fine); native apps (Tauri shell covers KP-style desktop).

## Sequencing

- After E2E 44/44 + the deploy pipeline secrets land (no urgency while
  brands are hand-built and working).
- Design review with the QuestHive Leptos experience before any code —
  they will have opinions on SSR hosting and WASM payload budgets.
