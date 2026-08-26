# Abandoned Checkouts — Pre-Order Capture

## What happened

Added server-side capture for checkout intent *before* an order exists. When a valid email is typed on Step 1 (delivery) and marketing consent is granted, the frontend upserts a `checkout_sessions` row with email, cart snapshot, locale, display currency, session/visitor ids, IP/country/city (server-derived from CF headers + GeoIP), referrer and UTM. Every subsequent cart change within the same session updates the same open row (latest cart wins); editing the email updates the row's email. Same email in a new session creates a new row (history).

- Table `checkout_sessions` (`1790000009`) with indexes on `email`, `session_id`, `updated_at`, partial `converted_at`.
- Repo `checkout_session_repo.rs` with `upsert` (CTE: update existing open row or insert), `list_abandoned` (`status` param: `abandoned` (default) → `converted_at IS NULL AND updated_at < 1h`, `converted` → `converted_at IS NOT NULL`, `all` → abandoned OR converted, plus search/country/utm + pagination + mirrored COUNT, 400 on invalid), `mark_converted` (called from `POST /orders` success), `purge_expired` (90d).
- Port `CheckoutSessionPort` + adapter `CheckoutSessionAdapter` + `AppState` wiring.
- Public `POST /api/v1/checkout-sessions` (CSRF-exempt, no auth, `X-Session-Id` header, IP/GeoIP server-enriched) and admin `GET /api/v1/admin/abandoned-checkouts?status=abandoned|converted|all` (`RequireAdminOrManager`, `PaginatedResponse`, frontend owns the toggle).
- Conversion hook in `POST /api/v1/orders` (`create_order_inner`) marks the open session as converted by `(email, session_id)`.
- Retention: nightly `DELETE WHERE created_at < now()-90d` via `DataRetentionWorker::purge_expired_checkout_sessions` (90d, matches analytics).
- Frontend `CheckoutForm.tsx` capture: valid email + 500ms debounce + `hasMarketingConsent()` + non-empty cart, `account-email-wins`, `X-Session-Id: getSessionId()`, UTM/referrer, plus cart sync on `getCartItems()` changes and `X-Session-Id` sent at order creation for conversion.
- Frontend `AbandonedCheckoutsPage.tsx` — `Abandoned | Converted | All` toggle (frontend-owned, `?status=` param, converted badge, `converted_at`/`converted_order_id` display).

No new `order_status` value, no `carts` table — pre-order intent lives in `checkout_sessions`.

## Why

`localStorage` cart + `sessionStorage` draft die with the tab. `track('begin_checkout')` has no email. The server only saw an order after Step 3, so every email-on-Step-1 walkaway was invisible and unrecoverable. This closes the first funnel leak (the second, abandoned *orders* via `pending_payment`, was already shipped as `GET /admin/abandoned-carts`).

## How it improves the codebase

- Single source of truth per `(session_id, email)` with bounded history (new session = new row, same session = update).
- Consent-gated at call site and cheap to verify; rate-limited via `X-Session-Id` (1 per 2s in-memory, same pattern as order idempotency).
- Hexagonal boundary respected: repo → port → adapter → AppState → route, consistent with `admin_abandoned_carts`.
- Admin visibility for the previously invisible stage: IP/location/UTM/cart/value/locale, filterable and paginated, with 90-day retention.
