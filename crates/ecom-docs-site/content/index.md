# Kiln ecom-engine

The Rust commerce kernel behind the Kiln brand family: products,
variants, carts, orders, payments (Stripe, PayPal, GoCardless, Bacs,
crypto), fraud scoring, subscriptions, invoicing, email, a fulfilment
provider port, multi-brand composition via `brand.toml`, and a
marketplace/dispatch vertical.

Dual licensed: GPLv3 community, commercial for hosted and embedded use
(see [Licensing](#licensing)).

- Memory-safe: Miri-checked, 1,027+ tests green in CI
- Hexagonal: your binary is the composition root; the kernel is library crates
- Multi-brand: one engine, N storefronts, per-brand feature flags and theme

## Quickstart

Brand onboarding is one command plus a config file:

```bash
git clone https://forgejo.wyattau.com/Kiln/ecom-engine.git
cd ecom-engine
scripts/new-brand.sh my-brand "My Brand" mybrand.example
```

That generates a composition-root repository (API binary, `brand.toml`,
Dockerfile, render.yaml, go-live checklist). See the
[Quickstart](quickstart.html) page for the full walkthrough.

## Migrating from Shopify or WooCommerce

The `ecom-import` CLI loads product, customer, order-history, and
redirect exports into a fresh engine database, idempotently:

```bash
cargo run -p ecom-import -- --format shopify --csv products.csv \
  --customers-csv customers.csv --orders-csv orders.csv \
  --redirects-csv redirects.csv --migrate
```

See the [Importer guide](importer.html) for the supported CSV dialects
and the dry-run report.

## Pages

- [Quickstart](quickstart.html): brand generation, configuration, deployment
- [Importer guide](importer.html): Shopify and WooCommerce migration
- [Admin API](admin-api.html): the `/api/v1/admin/*` surface
- [Deployment and operations](deployment.html): Render, backups, DR

## Licensing

The kernel is available under GPLv3 (community) or a commercial license
(hosted, embedded, or when GPL obligations do not fit). The workspace
manifest and README badge are being aligned to the canonical form; the
commercial license text is provided at contract time.
