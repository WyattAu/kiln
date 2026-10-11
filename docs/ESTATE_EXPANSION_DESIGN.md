# Estate Expansion Design — Four Verticals, One Kernel

**Status:** design. Verticals 1–2 (food-ops, commerce) are live; the
trade-services vertical is implemented through the billing hand-off
(`TRADE_SERVICE_VERTICAL.md`); tutoring is designed here, not built.
**Supersedes the single-vertical framing of** `TRADE_SERVICE_VERTICAL.md`
— that doc remains the trade-services implementation record.

## The portfolio

| # | Brand shape | Vertical | Engine state |
|---|---|---|---|
| 1 | KP — research chemicals (goods + policy-heavy) | commerce | live since v1 |
| 2 | Homebite — restaurant (takeaway/delivery/lockers) | food-ops | live since v1 |
| 3 | Carpentry — trade services (quote→book→invoice) + goods shop | **services** | implemented (ops-service), needs brand repo |
| 4 | Restaurant #2 — food-ops | food-ops | config-only, needs brand repo |
| 5 | Seller — single-seller goods shop | commerce | config-only, needs brand repo |
| 6 | **Tutoring** — tutors, 1:1 lessons, group classes, packages | **services (education)** | **designed here** |

Three of the six are `ops-service` shapes. That is no longer a
coincidence — it is the kernel's second vertical plane, and the design
question is what belongs in the shared scheduling core vs the vertical.

## Capability matrix — who needs what

| Capability | Carpentry | Restaurant | Seller | Tutoring | Lives in |
|---|---|---|---|---|---|
| Catalog / cart / checkout (goods) | shop side | sides/extras | whole business | courses, materials | engine (live) |
| Payments, 7 rails, confirm pipeline | ✓ | ✓ | ✓ | ✓ | engine (live) |
| Invoices (`InvoiceData`) | ✓ | ✓ | ✓ | ✓ | engine (live) |
| Quotes → acceptance | ✓ | — | — | ✓ (course quotes, school POs) | ops-service (live) |
| Resources + working hours | crews | — | — | tutors | ops-service (live) |
| Derived availability + booking claim | ✓ | — | — | ✓ | ops-service (live) |
| Deposit/balance billing policies | ✓ | — | — | ✓ (package deposits) | ops-service (live) |
| Materials procurement (at-booking / post-survey) | ✓ | — | — | **✗** | ops-service (live; unused by tutoring) |
| **Capacity-based group sessions** | ✗ | — | — | **✓ (classes)** | **new, ops-service** |
| **Recurrence (weekly series)** | occasional | — | — | **✓ (core need)** | **new, ops-service** |
| **Credential/vetting checks** | gas-safe, insurance | hygiene rating | — | **DBS, qualifications** | **new, ops-service** |
| **Session location (URL or address)** | site address | — | — | **meeting links** | **new (column), ops-service** |
| Zones / riders / lockers | ✗ | ✓ | ✗ | ✗ | ops-dispatch (live) |
| Commission splits, vendor portal | ✗ | (pilot) | ✗ | ✗ | ops-vendor (live) |

Read the last column carefully: **five of tutoring's six needs are
already-live engine or ops-service capabilities.** The new work is
group sessions, recurrence, vetting, and a location column — and every
one of those is *generic services-scheduling*, not education-specific.
Driving instructors, salons, and clinics need the same four things.

## The decoupling rule (and why tutoring doesn't get its own crate)

**Vertical crates own what only they need; the shared core owns what
two verticals need.** Carpentry already pulled resources, quotes,
availability, and billing policies into `ops-service`. Tutoring needs
four of those five untouched. A separate `ops-education` crate would
fork the scheduling core on day one — the exact drift the estate exists
to prevent (see `CRATE_BOUNDARIES.md`).

So: **tutoring is a consumer of `ops-service`, extended with four
generic capabilities**, each gated and each useful to the next
appointment-shaped business:

1. **Group sessions with capacity** — `class_sessions` +
   `class_bookings` (below). Carpentry ignores them; tutoring's group
   classes; a future gym's timetables.
2. **Recurrence materializer** — expands a weekly rule into concrete
   job/session rows, so every occurrence claims its window through the
   existing exclusion constraint. No runtime RRULE engine: rows are
   truth.
3. **Credential checks** — `resource_checks(resource_id, check_type,
   completed_at, expires_at)` with a `required_checks` list per
   deployment. Tutoring: `dbs`, `qualification`. Carpentry:
   `gas_safe`, `public_liability`. Booking visibility can require
   valid checks (expired = hidden), which is tutoring's safeguarding
   posture and carpentry's compliance one — same mechanism.
4. **`jobs.location`** — a text column. Carpentry stores an address,
   tutoring stores a meeting link. Generic; the quote's
   `site_address` JSONB remains for structured addresses.

What stays OUT of the shared core (vertical-owned, brand-side or later
crates): parent/child account relationships (identity domain,
`ecom-identity` — flag, don't build here), homework/materials
attachments, Zoom/Meet link provisioning (a hook concern), tutoring
specific tax rules.

## Group sessions + recurrence — schema sketch

```sql
-- A repeating group offering (e.g. "GCSE Maths, Tuesdays 17:00").
CREATE TABLE IF NOT EXISTS class_sessions (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    resource_id  UUID NOT NULL REFERENCES resources(id),
    title        TEXT NOT NULL,
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ NOT NULL,
    capacity     INT NOT NULL CHECK (capacity > 0),
    status       TEXT NOT NULL DEFAULT 'scheduled'
                 CHECK (status IN ('scheduled','in_progress','completed',
                                   'cancelled')),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Seats. UNIQUE(student, session) makes double-booking a student a DB
-- error; capacity is enforced with a counting INSERT guard.
CREATE TABLE IF NOT EXISTS class_bookings (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id  UUID NOT NULL REFERENCES class_sessions(id) ON DELETE CASCADE,
    user_id     UUID REFERENCES users(id),
    email       TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'booked'
                CHECK (status IN ('booked','attended','cancelled')),
    booked_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (session_id, email)
);
-- Capacity claim: the booking INSERT runs inside a transaction that
-- first locks the session row (SELECT ... FOR UPDATE) and counts
-- bookings — the same claim discipline as dispatch assignments.
```

The tutor's own window for a class session is ALSO claimed by a `jobs`
row (kind internal, linked via `class_sessions.job_id`) — so a tutor
cannot be double-booked between a 1:1 lesson and a class: **one
exclusion constraint rules every commitment**. Recurrence:

```rust
/// Expand a weekly rule into concrete claims. Rows are truth: every
/// generated occurrence goes through the same exclusion-constraint
/// insert as a hand-made booking, so a tutor's existing 1:1 job
/// skips that week's generated class (or the generate fails loudly).
pub struct WeeklySeries {
    pub resource_id: Uuid,
    pub time: (NaiveTime, NaiveTime),
    pub weekday: u8,
    pub until: NaiveDate,
    pub capacity: Option<u16>, // None → 1:1 jobs; Some → class_sessions
}
pub fn expand(series: &WeeklySeries, from: NaiveDate) -> Vec<Occurrence>;
```

Billing for tutoring rides the existing `billing_policies`
(`deposit_balance` = package deposits) plus the goods plane for
prepaid bundles (a 10-lesson package is a product; redemption drawdown
is a later wave — flag it, don't fake it with subscriptions'
`cadence_days`).

## Storefront + frontend (the STOREFRONT_KIT moment)

`STOREFRONT_KIT_DESIGN.md` diagnosed this correctly and its sequencing
precondition has passed. With FOUR brands needing frontends, the
per-brand fork is dead on arrival (KP's web is 112k lines / 11 locales;
nobody clones that). Plan:

1. **storefront-kit crate** (per the existing design): Leptos
   SSR+islands, themed from tenant config, API-only. MVP: catalog,
   product, cart, checkout, account.
2. **New in the kit, beyond the original MVP — the services slice:**
   quote request form, quote status/accept page, resource slot picker
   (consumes `GET /service/resources/{id}/slots`), booking
   confirmation, my-bookings. **This is what makes carpentry AND
   tutoring sellable** — both are booked, not carted.
3. **Restaurant #2**: fastest path is forking homebite's Astro app
   (15k lines, food-shaped — kitchen display and kiosk come free).
   Migrate onto the kit when the kit covers food extras.
4. **Tutoring frontend**: kit + services slice + two tutoring pages
   (find-a-tutor with subject filters from `resource_tags`, class
   timetable from `class_sessions`).
5. **Admin** stays per-brand for now (embedded SPAs), per the kit doc.

Sequencing note from the kit doc ("after E2E 44/44 + deploy secrets")
is satisfied. Design review with the QuestHive Leptos experience
before code, per the doc.

## Dogfooding ledger (what each vertical exercises)

| Capability | Dogfooded by |
|---|---|
| Scheduling core (resources, windows, exclusion booking) | carpentry + tutoring (+ any future appointment business) |
| Billing policies (deposit vs on-completion) | carpentry + tutoring |
| Quotes | carpentry + tutoring (school POs) |
| Credential checks | tutoring (DBS) + carpentry (gas safe) — first two consumers |
| Recurrence | tutoring first; carpentry maintenance contracts later |
| Group capacity | tutoring first; gym/classes later |
| Materials procurement | carpentry ONLY — first single-consumer capability; acceptable as vertical-owned, flagged |
| Food-ops (zones, kitchen, kiosk) | homebite + restaurant #2 |
| Marketplace (ops-vendor) | homebite pilot only — still single-consumer, still flagged |
| Storefront kit | seller (first), tutoring + carpentry (services slice), restaurant #2 (fork first, migrate later) |

A capability with exactly one consumer is a flag, not a failure —
materials and marketplace prove the estate tolerates it — but the
ledger makes the count visible so the fourth single-consumer
capability triggers a extraction-or-merge discussion instead of drift.

## Sequencing

1. **Unblock repos** — Forgejo token; `bootstrap-brand-repos.sh` ready.
2. **Consent fix + flags** — done (`research_use_consent`,
   `service_ops`).
3. **ops-service generalization** — **implemented**: `jobs.location`
   (address or meeting link), `resource_checks` (credential vetting
   with expiry), `series::expand` (weekly materializer — rows are
   truth, existing bookings skip occurrences via the exclusion
   constraint), `class_sessions`/`class_bookings` (capacity claimed
   under a session-row lock; the tutor's window still claimed by a
   `jobs` row, so one exclusion constraint rules every commitment).
   All live-tested in `live_schema.rs::checks_classes_and_series_generalisations`
   (checks validity/expiry, class-blocks-1:1, seats to capacity,
   series-materializes-4-of-5 around the collision).
4. **storefront-kit** skeleton + goods MVP; services slice second.
5. **Brand repos**: restaurant (homebite fork) and seller (config)
   launch first; carpentry and tutoring launch on kit + services slice.
6. **Later waves**: package drawdown, parent/child accounts
   (`ecom-identity`), invoice-email suppression for stage orders,
   `utoipa` annotations, marketplace KYC/payouts (still parked),
   booking-time enforcement of required checks (data + queries exist;
   the "required checks" list needs a config home).

## Explicit non-goals

- No `ops-education` crate — tutoring consumes `ops-service`.
- No runtime RRULE engine — materialized rows are truth.
- No marketplace work (single-seller shape chosen for the seller brand;
  KYC/payouts stay parked).
- No parent/child accounts in the engine slice — identity domain.
- No kit admin — per-brand SPAs remain the ops surface.
