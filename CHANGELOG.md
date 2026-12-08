# Changelog

All notable changes to the commerce engine. Semver tags; entries newest-first.
Earlier history predates this file and lives in `git log`.

## [Unreleased]

### Added
- **Next-tier preview**: `PromotionResolution.next_tier` and
  `ladder_next_tier` - the cheapest granting rung above the subtotal, even
  below the first rung; `POST /orders/validate` returns it as
  `next_tier: { label, discount_percent, remaining }`.
- **Credit-back visibility**: `credit_back_percent` on the cart quote and
  the order-created response.
- **Admin promotion preview**: `GET /api/v1/admin/promotions?subtotal=X`
  resolves the live config (layer, discount, next rung, rung table).
- **Pending-reservations view**: `GET /api/v1/admin/orders/pending-reservations`
  - stock held by unpaid orders, age vs rail timeout, remaining seconds.
- **Miri in CI**: `ecom-core` runs under the interpreter on every push
  (verified locally: 292 passed).

### Fixed
- Test linking on hosts with OpenSSL 4.x: `ecom-core` vendors OpenSSL 3.x
  (4.x dropped symbols the `openssl` 0.10.x crate references).
- `map_or_else` instead of `map_or_default` (stable on rustc 1.97 and
  accepted by clippy 1.100).

## [v1.114.3]

### Added
- `POST /api/v1/orders` response (`OrderCreated`) carries `promotion:
  { discount, label, free_shipping }` — the winning automatic promotion
  attribution (holiday calendar / standing ladder / legacy rule), omitted
  when no layer was active. Additive field; existing consumers unaffected.

## [v1.114.2]

### Added
- `POST /api/v1/orders/validate` now resolves the same automatic promotion as
  order creation and returns `promotion: { discount, label, free_shipping }`
  plus the adjusted `total` (Phase 3a parity). Read-only: no stock
  reservation, safe to call per cart change.

### Fixed
- Variant summaries derive `sold_out` from stock as well as the manual
  override (`sold_out = override OR stock <= 0`) — display truth no longer
  diverges from ordering truth for depleted variants.

## [v1.114.1]

- The standing-ladder + holiday-calendar promotions release (progressive
  spend tiers, per-tier free shipping, multiplicative code stacking).

## [v1.114.0]

- Promotions calendar enforcement + the brand-hook standing ladder; the
  `git_sha` build provenance on `/health`.
