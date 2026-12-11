# Admin API surface

All routes are under `/api/v1/admin/*` and require admin auth
(`RequireAdmin`). The complete handler list lives in
`crates/ecom-http/src/routes/` (one module per domain); this page maps
the domains an agency operator touches daily.

| Domain | Route module | Notes |
|---|---|---|
| Products and variants | `admin_products.rs` | create/update, variant CRUD, stock, images |
| Orders | `admin_orders.rs` | lifecycle, refunds, fulfilment |
| Payments | `admin_payments.rs` | Stripe, PayPal, GoCardless, Bacs, crypto rails |
| Subscriptions | `admin_subscriptions.rs` | cycles, dunning claims |
| Fraud | `admin_fraud.rs` | scoring and review queue |
| Email | `admin_emails.rs` | log with delivery status |
| Abandoned carts and checkouts | `admin_abandoned_carts.rs`, `admin_abandoned_checkouts.rs` | recovery with promo codes |
| API keys | `admin_api_keys.rs` | per-tenant keys |
| Feature overrides | `admin_features.rs` | runtime feature table |
| Saved views | `admin_views.rs` | operator dashboards |
| Workers | `admin_workers.rs` | background job visibility |
| SEO | `seo.rs` | redirects CRUD + bulk import (`/admin/seo/redirects`, `/admin/seo/redirects/bulk`) |
| Vendors | `admin_vendors.rs` | marketplace vendor management |

The admin frontend (SolidJS, `ecom-frontend/src/components/admin/`)
consumes this surface: Dashboard, Products, Orders, Payments,
Subscriptions, Batches, Analytics, Audit, Blog, SEO Redirects.

## Conventions

- Responses use the estate's JSON envelope (`ApiResponse::ok`).
- Pagination is `page`/`per_page` with `total` in the payload.
- Destructive routes log to the tamper-evident audit chain
  (`auditlog` crate pattern).
