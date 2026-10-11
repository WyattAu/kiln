# Trade-Services Vertical — Design

**Status:** design, not implemented. Nothing in this doc is wired.
**Origin:** expansion discussion, 2026-10-10. Three new brand shapes were
assessed against the engine: a restaurant (config-only), a single-seller
shop (config-only, one blocker), and a trade-services business — carpentry
first, plumbing/roofing/landscaping as the template case.

## Verdicts (from the exploration that produced this doc)

| Vertical | Engine fit | Verdict |
|---|---|---|
| Restaurant | 🟢 native — Homebite already proves it end-to-end | config only |
| Single seller (goods) | 🟢 strong, one blocker | config only after consent fix |
| Trade services | 🔴 absent — zero quote/booking/job schema in the engine | new vertical, this doc |

Decisions taken during the discussion:

1. **Build in-engine** as a new `ops-service` crate, following the
   `ops-dispatch` / `ops-vendor` template.
2. **Separate deployment** — the carpentry brand is its own Forgejo org,
   its own binary, its own database. Engine-owned tables are therefore
   inert on KP and Homebite (never applied by their binaries; the boot
   patch is `IF NOT EXISTS` additive only).
3. **Billing is a per-brand admin choice** — deposit-and-balance or
   pay-on-completion, selected at runtime, not compiled in.
4. **Hybrid catalogue** — the business sells real goods AND services.
   Goods keep the full cart path; services go quote → job → invoice.
5. **Materials procurement is a per-job choice** — `at_booking` (reserve
   from stock immediately) or `post_survey` (order after site survey).
6. **Customer self-booking** from admin-provided availability, with
   structurally-impossible double-booking.
7. **One invoice per commercial commitment** — a job's labour and its
   materials land on one document; shop purchases stay separate orders.

## Prerequisite 0 — the consent gate (blocks BOTH non-food brands)

`crates/ecom-http/src/routes/orders.rs:1105`:

```rust
if !food_ops && (!body.consent_age || !body.consent_research || !body.consent_terms) {
    return Err(CoreError::BadRequest(
        "Order requires 18+ age confirmation, research-use acknowledgement and terms acceptance".into(),
    ));
}
```

This is a Kingston Peptides legal posture that leaked into the shared
checkout path. Any non-`food_ops` brand — the seller shop, the carpentry
shop — must send a **research-use acknowledgement** on every order or
checkout 400s. This is wrong for both and is a legal/UX smell.

**Fix:** gate on an explicit flag, not on the absence of food — but keep
the food exemption:

```rust
// ecom-core FeatureFlags gains:
/// Require 18+ / research-use-only / terms consent on order creation
/// (research-chemicals posture; consulted only for non-food brands).
pub research_use_consent: bool,

// orders.rs
if !food_ops && research_use_consent
    && (!body.consent_age || !body.consent_research || !body.consent_terms) { ... }
```

**Default `true`, and the `!food_ops` clause stays.** This is deliberate
(fail-closed), not caution for its own sake:

- Brand repos consume the engine by tag pin and bump independently. A
  pure-flag gate defaulting ON would require consent for **homebite's
  food orders** the moment homebite bumps (their brand.toml doesn't set
  the key, and food orders never carried the trio). The `!food_ops`
  clause preserves current behaviour for every existing deployment with
  **zero brand.toml edits**: KP (non-food) keeps its gate, homebite
  (food) keeps its skip.
- Defaulting ON means an engine bump can never silently strip a brand's
  legal gate. Ordinary-commerce brands opt out explicitly with
  `research_use_consent = false` — the bootstrap script sets this for
  the seller and carpentry brands.

Requires: `Default` impl, `FEATURE_CATALOG` entry,
`get_feature_default` arm, `apply_feature_overrides` match arm, and two
new `validate_order_request` tests. **Implemented** — see
`orders.rs` (`research_use_consent`), `brand_config.rs`, `tenant_config.rs`,
`admin_features.rs`; `ecom-http` 231 → 233 in the AGENTS.md inventory.

Same leak class, same fix cycle: `batch_tracking` (doc comment says
"pharma-specific", defaults `true`), `solubility_data`, `sds_download`,
`pubchem_links`, `regulatory_scanner`. Audit whether any non-KP brand
needs them and consider a `research` feature family.

## The domain inversion

The engine is cart-centric. Trade services are quote-centric. Money moves
at **two** points, not one:

```
Engine (goods):      cart → order → pay → fulfil → done
Trade services:      enquiry → quote → accept → schedule → work → variations → invoice
                                                           ↑ deposit      ↑ balance
```

`PaymentStatus { Pending, Confirming, Completed, Failed, Expired,
Refunded }` has no `PartiallyPaid`/`OnAccount`. **We do not extend it.**
A deposit is simply the first `confirm_payment` and the balance the
second — both idempotent through `payment_pipeline::confirm_payment`,
which is the one clean integration point every rail already funnels
through. Shared-enum churn with three live brands is avoided entirely.

## Crate layout — `crates/ops-service/`

Mirrors `ops-dispatch` exactly: domain types + a gated `schema.rs` whose
`apply_service_schema()` is invoked **only** by trade-service binaries.
Commerce binaries never call it; food-ops binaries never call it.

```
crates/ops-service/
├── lib.rs        # crate doc + the module manifest
├── quote.rs      # Quote, QuoteLine, QuoteRevision, acceptance
├── job.rs        # JobStatus state machine, CAS transitions (mirror dispatch/assignment.rs)
├── schedule.rs   # Resource, ResourceHours, availability, booking claim
├── billing.rs    # BillingPolicy (deposit_balance | on_completion), InvoiceData render
├── materials.rs  # JobMaterial lines; at_booking reserve | post_survey ordering
└── schema.rs     # pub async fn apply_service_schema(pool) -> usize  (gated DDL)
```

Wiring:

- `ecom-http` gains a Cargo feature `service = ["dep:ops-service"]`
  (NOT default-on — unlike `delivery`/`marketplace`, do not repeat the
  ungated-mount mistake; see "Gating" below).
- Routes land in `ecom-http/src/routes/service/` behind the feature,
  each handler checking `state.brand_config().features.service_ops`
  (the `require_food_ops()` pattern from `routes/menu.rs:19`).
- `FeatureFlags` gains: `service_ops`, `service_quotes`,
  `service_self_booking` (+ admin-set billing policy, below).
- `FulfilmentMethod` gains `ServiceVisit`. The enum is closed and
  non-`#[non_exhaustive]` (`ecom-fulfilment/src/lib.rs:18`); adding a
  variant is fine — it is this repo — but `match`es in
  `ecom-worker/src/fulfilment_adapters.rs` and `routes/orders.rs:463`
  must be updated. The strategy itself is thin: the real scheduling
  logic lives in `ops-service::schedule`; the strategy just fires the
  "job scheduled" hand-off once a booking exists.

## Schema sketch

**Tenancy: vertical-only tables follow the `ops-dispatch` pattern** — the
DDL lives in [`schema.rs`] and is applied ONLY by trade-service binaries
at boot. It does NOT enter the shared migration chain and gets NO
boot-patch twin. This narrowed from the original draft (which wanted a
chain migration + twin) for three reasons:

1. **Separate deployment** — KP and Homebite databases never grow
   service tables at all, strengthening "inert" from *unused* to
   *absent*.
2. **Precedent** — AGENTS.md already blesses this class: "Genuinely
   food-ops-only tables (`rider_profiles`, `dispatch_zones` …) stay
   unpatched". `apply_dispatch_schema` is the exact template.
3. **Convergence rule is conditional** — `fresh_chain` binds migrations
   that exist; nothing in the chain needs a twin. Avoids doubling the
   two-path drift surface for tables most brands will never touch.

The trade binary calls `apply_service_schema` after `run_migrations`,
exactly as the food-ops binary calls `apply_dispatch_schema`.

```sql
-- Resources: trades / crews / vans that do the work.
CREATE TABLE resources (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'crew',        -- crew | individual | vehicle
    active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Admin-maintained working windows + holidays. The INPUT to availability.
CREATE TABLE resource_hours (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    resource_id UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
    weekday INT NOT NULL CHECK (weekday BETWEEN 0 AND 6),
    starts_at TIME NOT NULL,
    ends_at TIME NOT NULL,
    -- one row per resource per weekday is NOT required; multiple shifts allowed
    UNIQUE (resource_id, weekday, starts_at)
);
CREATE TABLE resource_holidays (
    resource_id UUID NOT NULL REFERENCES resources(id) ON DELETE CASCADE,
    day DATE NOT NULL,
    PRIMARY KEY (resource_id, day)
);

-- Quotes: immutable once sent; acceptance pins a revision.
CREATE TABLE quotes (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    number TEXT NOT NULL UNIQUE,               -- Q-2026-000123
    user_id UUID REFERENCES users(id),
    email TEXT NOT NULL,
    site_address JSONB,
    status TEXT NOT NULL DEFAULT 'draft'
        CHECK (status IN ('draft','sent','accepted','rejected','expired','superseded')),
    subtotal NUMERIC(10,2) NOT NULL DEFAULT 0,
    tax_total  NUMERIC(10,2) NOT NULL DEFAULT 0,
    total      NUMERIC(10,2) NOT NULL DEFAULT 0,
    valid_until DATE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE quote_lines (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    quote_id UUID NOT NULL REFERENCES quotes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('labour','material')),
    -- material lines MAY reference the catalogue; labour lines never do.
    product_variant_id UUID REFERENCES product_variants(id),
    description TEXT NOT NULL,
    quantity NUMERIC(10,2) NOT NULL CHECK (quantity > 0),
    unit_price NUMERIC(10,2) NOT NULL CHECK (unit_price >= 0),
    tax_rate_id UUID REFERENCES tax_rates(id),
    line_total NUMERIC(10,2) NOT NULL
);
CREATE TABLE quote_revisions (   -- a sent quote is never mutated
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    quote_id UUID NOT NULL REFERENCES quotes(id) ON DELETE CASCADE,
    revision INT NOT NULL,
    snapshot JSONB NOT NULL,        -- full line set at send time
    sent_at TIMESTAMPTZ,
    UNIQUE (quote_id, revision)
);

-- Jobs: the unit of work between acceptance and invoice.
CREATE TABLE jobs (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    job_number TEXT NOT NULL UNIQUE,
    quote_id UUID REFERENCES quotes(id),
    user_id UUID REFERENCES users(id),
    status TEXT NOT NULL DEFAULT 'accepted'
        CHECK (status IN ('accepted','scheduled','awaiting_materials',
                          'in_progress','completed','invoiced','closed','cancelled')),
    material_procurement TEXT NOT NULL DEFAULT 'at_booking'
        CHECK (material_procurement IN ('at_booking','post_survey')),
    resource_id UUID REFERENCES resources(id),
    starts_at TIMESTAMPTZ,
    ends_at TIMESTAMPTZ,
    deposit_due NUMERIC(10,2) NOT NULL DEFAULT 0,
    balance_due NUMERIC(10,2) NOT NULL DEFAULT 0,
    invoice_number TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- a scheduled job MUST occupy a real window
    CHECK (status NOT IN ('scheduled','in_progress','completed')
           OR (starts_at IS NOT NULL AND ends_at IS NOT NULL AND starts_at < ends_at))
);

-- Goods pulled INTO a job's scope (distinct from shop purchases).
CREATE TABLE job_materials (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    job_id UUID NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    product_variant_id UUID NOT NULL REFERENCES product_variants(id),
    quantity INT NOT NULL CHECK (quantity > 0),
    unit_price NUMERIC(10,2) NOT NULL,
    state TEXT NOT NULL DEFAULT 'requested'
        CHECK (state IN ('requested','ordered','received','reserved','installed','cancelled'))
);

-- Admin-set billing policy (the "offer as a choice" requirement).
CREATE TABLE billing_policies (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL UNIQUE,
    terms TEXT NOT NULL CHECK (terms IN ('deposit_balance','on_completion')),
    deposit_pct NUMERIC(5,2) NOT NULL DEFAULT 0 CHECK (deposit_pct BETWEEN 0 AND 100)
);
```

### Double-booking is a DB error, not an app check

Restaurant `services/scheduling.rs` generates 30-minute slots from
per-vendor wall-clock hours, requires `orders.vendor_id`, and has no
occupancy model — it cannot serve trade scheduling. Jobs are ranges, not
slots: "Dave + van, Tue 14th, 08:00–17:00". Make overlap structurally
impossible, the same discipline as `dispatch/assignment.rs` CAS claims,
pushed into the schema:

```sql
ALTER TABLE jobs ADD CONSTRAINT jobs_no_resource_overlap
    EXCLUDE USING gist (
        resource_id WITH =,
        tstzrange(starts_at, ends_at) WITH &&
    ) WHERE (resource_id IS NOT NULL AND status IN
        ('scheduled','in_progress'));
```

A cancelled job frees its window automatically (the partial index drops
it). Requires `btree_gist` — add to the extension pre-flight list next to
`pgcrypto`/`pg_trgm`/`vector` in `ecom_db::run_migrations`.

**Self-booking flow:** customer requests slot → `INSERT` job with
`status='scheduled'` → exclusion constraint rejects overlap with a
mapped, human-readable error → on success, create the job and take the
deposit if the brand's policy says so. Availability shown to customers is
DERIVED (resource hours − booked ranges − buffer) and must be
materialised or cached; do not range-join per storefront page load.

## Billing: one invoice per commitment

`InvoiceData` (`ecom-worker/src/invoice_generator.rs:84`) is already
generic — seller/buyer blocks, `items: Vec<InvoiceLineItem>`, tax, due
date. It does not care where lines came from. So:

- **A job's invoice** = labour lines (`quote_lines` where kind='labour')
  ∪ material lines (`job_materials`), rendered into ONE `InvoiceData`.
  Do **not** put labour into `order_items` — that table requires
  `product_variant_id NOT NULL` (`1700000004_create_orders.sql:23`),
  and faking a variant for labour is the synthetic-batch hack in
  disguise.
- **Shop purchases** stay ordinary cart→order→payment flow, untouched.
  Goods bought in the shop and a booked install are two commitments,
  two documents — normal and correct.
- **Deposit/balance** = two `confirm_payment` calls against the job's
  order-record, each idempotent, gated on `billing_policies.terms`.
  Admin toggles the active policy via a small admin route backed by
  `billing_policies` (pattern-match on `feature_overrides` /
  `feature_flag_repo.rs`).

## Materials: the per-job procurement choice

`materials.rs` owns exactly one seam — goods pulled into a job's scope.
It is the only place the goods world and the service world touch.

- `at_booking` → reserve FIFO from `batches` at job confirmation via a
  new `reserve_for_job` that mirrors
  `StockService::reserve_for_variant_tx` (`stock_service.rs:112`).
  The existing checkout hard-fail (`orders.rs:998` — zero batches ⇒
  cancel order) does NOT apply here because service lines never enter
  the cart.
- `post_survey` → lines start `requested`; job sits in
  `awaiting_materials`; admin raises a **material order** (see below);
  on receipt, lines advance `ordered → received → reserved` and stock
  increments.

**Note on purchase orders:** the existing `purchase_orders` table
(`ecom-db/src/lib.rs:901`) is an inbound B2B artifact — company fields,
VAT number, net terms, `order_id` FK, and **no line items**. It is the
customer's PO to you. The post-survey supplier order is a different
thing and needs its own table (`material_orders` + `material_order_lines`)
— small, but do not shoehorn it.

## Gating — do not repeat the marketplace leak

`marketplace` is a default-ON Cargo feature that gates exactly two
`#[cfg]` lines (`routes/stripe.rs:378,406`) while every vendor route
mounts unconditionally; `FeatureFlags::vendor_marketplace` is read by
zero code. `FeatureFlags` overall: ~40 of 54 fields are read by no
engine code — flags are frontend hints, not server gates.

Rules for this vertical:

1. `service` Cargo feature gates the `ops-service` dependency and the
   route modules (`#[cfg(feature = "service")]`), NOT default-on.
2. Every handler ALSO checks `features.service_ops` at runtime (the
   `require_food_ops()` pattern) — compile-time and runtime gates, both.
3. Every new flag gets a `FEATURE_CATALOG` entry and an
   `apply_feature_overrides` arm so admin toggles actually do something
   server-side.

## Repo + organization bootstrap

One org per brand, matching the estate (`Kiln/ecom-engine`,
`KP/kp_ecom`, `homebite/homebite_mono`). Org/repo names are placeholders
pending real business names; Forgejo supports renames, only the remote
URL changes.

| Org | Repo | Contents | Bootstrap |
|---|---|---|---|
| `carpentry` | `carpentry_mono` | trade-services brand binary (uses `ops-service`), web app | clone `starter`, add `service` feature |
| `seller` | `seller_mono` | single-seller goods shop | clone `starter`, config only |
| `restaurant` | `restaurant_mono` | food-ops brand | clone `starter`, `food_ops = true` |

`scripts/bootstrap-brand-repos.sh` (added with this doc) creates the
orgs and repos via the Forgejo API and scaffolds each brand from
`starter`. It requires `FORGEJO_TOKEN` with `write:organization` +
`write:repository` — **not available in this environment** (verified:
API reachable, unauthenticated create → 401; no token in env, no
credential helper, git-SSH is git-shell only). Run it interactively
once a token exists.

## Build order

1. **Consent-gate fix** (`research_use_consent`) — unblocks seller AND
   carpentry. Small; ship first.
2. **`ops-service` skeleton** — `lib.rs`, `schema.rs` (gated DDL,
   `ops-dispatch` tenancy: no chain migration, no boot-patch twin),
   `job.rs` CAS state machine with tests mirroring `ops-dispatch`'s.
   Proves the crate pattern end to end. **Implemented** — 8 lib tests;
   the state machine gained a fork the original sketch lacked
   (`scheduled ⇄ awaiting_materials`, cancellation from every
   pre-invoice status — a completed-but-uninvoiced job is cancellable,
   an invoiced one is not: that's refund territory).
3. **`quote.rs` + `billing.rs`** — quote-to-cash spine; `billing_policies`
   makes deposit-vs-completion a runtime admin choice.
   **Implemented** — quote lifecycle (`draft → sent → accepted |
   rejected | expired | superseded`, sent quotes immutable, revisions
   supersede), exact-decimal line math through `Money` (rounded line
   totals summed exactly), and the conservation discipline from the
   commission split: deposit computed + rounded first, balance derived
   by subtraction, so `deposit + balance == total` always. Two CAS
   transitions in `schema.rs` (`transition_quote`, `transition_job`).
   Tax is recorded per line (`tax_rate_id`) but computation defers to
   the invoice hand-off step. 14 tests.
4. **`schedule.rs`** — resources, hours, exclusion-constraint booking,
   derived availability. The long pole; build last so real job
   durations from real quotes inform it. **Implemented** — pure
   interval arithmetic (`free_gaps`, `bookable_windows` with
   clip-to-lead-time-not-drop semantics, half-open `[start, end)`
   convention so back-to-back jobs don't conflict) plus
   `validate_booking` with ordered, customer-specific rejections and a
   spanning-window rejection (a job crossing a lunch break inside one
   window pair books nothing). The DB exclusion constraint remains the
   race arbiter; `schema::is_double_booking_error` maps its `23P01`
   for the race-loser path. Localizing `resource_hours`
   weekday+TIME rows to UTC windows is the caller's job (brand
   timezone) — done at the routes step. 11 tests.
5. **Bootstrap the three brand repos** (script) — restaurant and seller
   can launch on step 1 alone.

## Step 5 status — engine wiring (implemented)

`ecom-http` gains a `service = ["dep:ops-service"]` Cargo feature
(**not** default-on) plus a `routes/service.rs` module with the full
runtime-flag discipline: every handler checks
`features.service_ops`, and nothing mounts without the compile-time
feature. `FeatureFlags::service_ops` exists (Operations category,
default off, admin-toggleable via the four standard touch points).

Routes:
- Admin (`RequireAdminOrManager`): resource create/list, weekly-hours
  replace (atomic delete+insert), quote create (server-side `Money`
  totals — client totals never trusted), send (writes the immutable
  revision snapshot), accept, job list.
- Public: `GET /service/resources/{id}/slots` (derived availability;
  `tz_offset` param localizes `resource_hours` to UTC; holidays block
  full local days) and `POST /service/quotes/{id}/book` — a `sent`
  quote transitions to `accepted` here, the proposal re-validates
  against the resource calendar, and the INSERT is the claim: a lost
  race surfaces `23P01` → friendly 409.

Store queries (resources, hours, booked ranges, job insert/list, quote
insert/get) live in `ops-service::schema` — NOT `ecom-db` — because
`ecom-db` repos sit beside the engine migration chain and these tables
deliberately never join it.

Still open at this layer: `utoipa` annotations, and suppressing the
confirm pipeline's standard invoice email for stage orders (a stage
order has no `order_items`; the job's real invoice renders from
`InvoiceData` at the invoice hand-off wave).

## Billing hand-off (implemented)

Each collection point gets its own engine order, born `pending_payment`
and linked on the job (`deposit_order_id` / `balance_order_id` +
`*_paid_at`, idempotent boot-DDL columns). Two admin endpoints:

- `POST /admin/service/jobs/{id}/payment-order {stage}` — idempotent
  creation (a linked stage returns the existing order); amount comes
  from the job's `deposit_due`/`balance_due`, email from the quote,
  order number from the brand prefix.
- `POST /admin/service/jobs/{id}/confirm-stage {stage}` — the
  human-verified pass: `payment_pipeline::confirm_payment_allow_drift`
  on the stage order (all standard side-effects fire), `*_paid_at`
  recorded, and a confirmed balance advances the job to `invoiced`.
  Per-order idempotency: a repeat confirm no-ops.

Why two orders, not one partial payment: `confirm_payment` is
idempotent per order — a second pass against the SAME order would
no-op, so the deposit and balance must be separate commitments. That
matches the one-document-per-commitment rule (deposit receipt, balance
invoice) and avoids touching the shared `PaymentStatus` enum.

## Live-DB integration suite (implemented)

`crates/ops-service/tests/live_schema.rs` — 4 `#[ignore]`d tests, wired
into `gate.sh`'s `chain-tests` phase (the same scratch-Postgres phase
as `fresh_chain`/`brand_chain`). Proves the things unit tests cannot:

- `apply_service_schema` runs clean AND is idempotent on re-run
  (extensions, tables, the exclusion constraint's DROP/ADD pair).
- The exclusion constraint actually fires `23P01` on overlap and
  `is_double_booking_error` maps it; adjacency is NOT a conflict;
  another resource's same window is fine; cancellation frees the
  window for rebooking.
- `transition_job`/`transition_quote` claim exactly once — the race
  loser sees zero rows.
- The quote lifecycle SQL follows the state machine, including the
  non-edges (`sent → sent` impossible).

Boot sequence mirrors a trade-service binary: `run_migrations` →
`apply_schema_patches` (**`tax_rates` is patch-only — patches are NOT
optional**) → `apply_service_schema`.

The suite earned its keep immediately, catching two real bugs before
any brand did: `resource_hours` times were bound as Rust `String`
against `TIME` columns (stringly-typed time, fixed to `NaiveTime`
end-to-end), and a `weekday i16` column mismatch against the DDL's
`INT`. Tests serialize on a **session advisory lock held on a dedicated
standalone connection** (the AGENTS.md pinned-connection discipline) —
concurrent boots race the shared `apply_schema_patches` DDL, which a
real brand never does.

Every step runs `./scripts/gate.sh` — not the hand-run trio; the gate's
fingerprinting and test-inventory phases exist because the hand-run
version produced three confident wrong answers
(`docs/ENGINEERING_LOOP.md`). Adding tests means updating the inventory
table in `AGENTS.md` in the same commit.

## Out of scope (deliberately)

- Marketplace / multi-vendor anything (the "seller" brand is
  single-seller; `ops-vendor` stays as-is, including its known
  commission-on-Stripe-only gap — tracked separately).
- Fixing the marketplace route leak beyond what this vertical needs.
- Customer-facing rescheduling/cancellation flows (admin-only v1).
- Travel-time modelling between jobs (buffer constant only).
