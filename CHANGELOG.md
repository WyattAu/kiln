# Changelog

All notable changes to the commerce engine. Semver tags; entries newest-first.
Earlier history predates this file and lives in `git log`.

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
