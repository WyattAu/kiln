# OpenAPI coverage (5.5) - measured 2026-12-10

The convention says "every public /api/v1 route gains a #[utoipa::path]
annotation when touched (ratchet, not big-bang)". The measurement: **14
handlers in the spec against ~340 public handlers** across 60+ modules.

## The worst gaps (handlers not in the spec)

| Module | Gap | Module | Gap |
|---|---|---|---|
| auth | 27 | analytics | 15 |
| seo | 23 | courier | 13 |
| analytics_enhanced | 16 | refunds | 12 |
| vendor_portal | 16 | orders | 11 |
| dispatch | 11 | products | 11 |
| service | 11 | reviews | 10 |

Full inventory: regenerate with the per-module script in this session's
notes (`pub async fn` per routes/*.rs vs the openapi.rs handler refs).

## What is covered

health, products::list_products, payments::list_coins, public_api
(list_products/list_orders/get_order), auth (login/register/refresh/
register_rider), orders (create_order/validate_cart), menu (availability/
prep_quote).

## The honest plan

The ratchet as written cannot converge from this distance with
"when touched" alone. Options for the owning team:
1. **A CI coverage threshold** (e.g. no module may DROP below its
   recorded count) - stops the rot without a big-bang.
2. **Per-module sprints**: the read-only storefront surface first
   (products, blog_posts, tenant_config, fx, reviews) - those are the
   contract the mobile/web clients consume.
3. The generated spec is a published artifact: mobile app, web app and
   static pages "deploy independently and consume this API" - the gap is
   a real integration risk, not a documentation nicety.
