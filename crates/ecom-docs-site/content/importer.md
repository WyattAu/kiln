# Importer guide: migrating to the engine

`ecom-import` loads Shopify and WooCommerce exports into a fresh engine
database through the kernel repository contracts (no raw SQL). Every run
is idempotent: products upsert by handle/slug, variants sync when price,
compare-at, stock, name, or image drift, customers and orders skip when
already imported.

## Products

```bash
cargo run -p ecom-import -- --format shopify --csv products.csv --migrate
cargo run -p ecom-import -- --format woo --csv products.csv --migrate
```

| Dialect | Handles |
|---|---|
| Shopify (`--format shopify`) | products export, one row per variant, grouped by `Handle`; minor-unit prices; European decimal commas; quoted thousands separators |
| WooCommerce (`--format woo`) | built-in export: `Type` simple/variable/variation, `Parent` grouping, sale-price precedence, `Published` 1/-1 -> active/draft, synthesized default variant for simple products |

Rules that protect your data:

- Unknown SKU-less rows never become phantom variants.
- An order whose items all fail SKU resolution is not inserted; the
  report names the unresolved SKUs.
- `order_items.price` is CHECK-constrained positive; zero-price rows are
  skipped with a note.

## Customers

```bash
... --customers-csv customers.csv
```

Rows upsert by case-insensitive email. Existing emails are never
touched (no password or role overwrite). Imported accounts get a
no-login password hash; customers reset their password through the
storefront on first login.

## Order history

```bash
... --orders-csv orders.csv
```

- Historical placement dates are preserved (the kernel inserts explicit
  timestamps; no "imported today" flattening).
- Status mapping: paid -> `paid`, fulfilled -> `shipped`, refunded ->
  `refunded`, cancelled/voided -> `cancelled`, everything else ->
  `pending_payment`.
- GBP only in v1: the kernel stores one base currency, and FX-locked
  display totals do not exist historically. Non-GBP rows are skipped
  with a note.
- No payment rows, emails, FX locks, or stock side effects are
  generated: history is history.

## Redirects

```bash
... --redirects-csv redirects.csv
```

Accepts the Shopify admin redirect export (`Redirect from`, `Redirect
to`) or a generic `source_path,target_path[,status_code]` file. Rows
land in `seo_redirects` (301 default) and are served by the kernel's
redirect middleware; the admin UI manages them afterwards.

## Fresh database

```bash
... --migrate --create-db
```

Runs the kernel migration chain and schema patches. The CLI fails
loudly (exit 3) when the applied count is below the embedded chain
(missing `pgvector` is the classic cause: use a pgvector-enabled
Postgres image); `--allow-shortfall` overrides for boot-patch-only
databases.
