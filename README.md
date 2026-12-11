# Kiln

> The Rust commerce engine for real-time, food-ops, and multi-brand deployments.

[![Rust](https://img.shields.io/badge/Rust-2024-000000?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-GPLv3%20OR%20commercial-blue)](./LICENSE)
[![Tests](https://img.shields.io/badge/tests-passing-brightgreen)](#testing)
[![Miri](https://img.shields.io/badge/Miri-verified-yellow)](#memory-safety)

**Kiln** is a production-ready, memory-safe, hexagonal-commerce engine written in Rust. It powers [KP](https://kp_ecom.example) and [Homebite](https://homebite.example): two live commerce platforms running on the same engine.

```
cargo install create-kiln-app
cd my-store && cargo run -p store-server
# → running store at :4000, OpenAPI at /api/v1/openapi.json
```

---

## Why Kiln

| Feature | Kiln | Medusa | Vendure | Saleor | Shopify |
|---------|------|--------|---------|--------|---------|
| Language | **Rust** | TypeScript | TypeScript | Python | Ruby |
| Memory safety | **✓ (unsafe=deny)** | ✗ | ✗ | ✗ | ✗ |
| WebSocket/SSE | **✓** | ✗ | ✗ | ✗ | ✗ |
| Push notifications | **✓ FCM/APNs** | ✗ | ✗ | ✗ | ✗ |
| Payment idempotency | **✓ DB claim** | ✓ workflow | ✓ handler | ✗ | ✓ GraphQL |
| Fulfilment strategies | **5 methods** | Provider model | Handler+state machine | Fulfillments per WH | Apps |
| Food-ops built-in | **✓ zones/riders/lockers** | ❌ | ❌ | ❌ | ❌ |
| Multi-brand | **✓ BrandConfig + gates** | ❌ | ❌ | ❌ | ❌ |
| Property-based tests | **✓ proptest** | ✗ | ✗ | ✗ | ✗ |
| Admission control | **✓ load-shedding** | ✗ | ✗ | ✗ | ✗ |
| CLI onboarding | **✓ `create-kiln-app`** | `create-medusa-app` | `docker compose up` | `docker compose up` | Store admin |

**Unique differentiators:**
- **Only engine with WebSocket + SSE**: all 20 competitors surveyed use webhook-only
- **Only Rust-based**: guaranteed memory safety, zero-cost abstractions, Miri verification
- **Only one with 5 fulfilment methods**: Shipment, Collection, Dispatch, Machine, Locker
- **Only one with built-in food-ops**: dispatch zones, rider tracking, PostGIS, device commands
- **Only one with multi-brand**: one engine, N brand repos via BrandConfig feature gates

---

## Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                    Brand Binary (e.g. homebite-server)       │
│  - brand.toml hydration (SSOT)                              │
│  - AppState assembly + feature gates                        │
│  - Fulfilment strategy registration                         │
│  - Realtime backbone (hub + Redis Streams)                  │
│  - Supervised workers                                       │
└───────────────────┬─────────────────────────────────────────┘
                    │ depends on (git dep, pinned tag)
┌───────────────────▼─────────────────────────────────────────┐
│  ecom-engine (13 crates, 82K lines Rust)                    │
│                                                             │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐   │
│  │ ecom-core│  │ecom-auth │  │ ecom-db  │  │ecom-http │   │
│  │ Domain   │  │Auth/MFA  │  │SQLx repos│  │324 routes│   │
│  │ types,   │  │sessions  │  │+migrate  │  │ports +   │   │
│  │ Money    │  │API keys  │  │+patches  │  │adapters  │   │
│  └──────────┘  └──────────┘  └──────────┘  └──────────┘   │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐   │
│  │ecom-wallet│ │ecom-email│  │ecom-     │  │ecom-     │   │
│  │HD wallet │  │Resend +  │  │notify    │  │realtime  │   │
│  │BIP32/39  │  │Tera templ│  │FCM/APNs  │  │WS hub +  │   │
│  └──────────┘  └──────────┘  └──────────┘  └──────────┘   │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐   │
│  │ecom-     │  │ecom-     │  │ops-      │  │ops-devices│  │
│  │fulfilment│  │worker    │  │dispatch  │  │commands + │  │
│  │strategy  │  │poller +  │  │zones +   │  │telemetry  │  │
│  │port      │  │publisher │  │riders    │  │           │  │
│  └──────────┘  └──────────┘  └──────────┘  └──────────┘   │
│  ┌──────────┐                                                   │
│  │ops-vendor│                                                   │
│  │commission│                                                   │
│  └──────────┘                                                   │
└─────────────────────────────────────────────────────────────────┘
```

**Hexagonal architecture:** Port traits → adapters → SQLx repositories. Business logic never touches the database directly. Brand binaries wire everything via `AppState::build_state()`.

---

## Quick Start

### 1. Use the starter template

```bash
cargo install create-kiln-app
create-kiln-app my-restaurant
cd my-restaurant
```

### 2. Manual setup

```bash
# Clone the engine
git clone https://github.com/WyattAu/kiln.git
cd ecom-engine

# Run locally
cargo run -p homebite-server  # or your brand binary

# API available at http://localhost:4000
curl localhost:4000/api/v1/openapi.json  # contract
curl localhost:4000/api/v1/health       # health check
```

### 3. Environment variables

```bash
DATABASE_URL=postgres://user:pass@localhost:5432/your_store
JWT_SECRET=$(openssl rand -base64 48)
CORS_ORIGINS=http://localhost:3000  # your frontend origin
```

---

## Key Concepts

### Brand Configuration (`brand.toml`)

Single source of truth per store. Defines identity, feature gates, shipping zones, and payment rails. Secrets never go in brand.toml.

```toml
[brand]
name = "My Restaurant"
domain = "myrestaurant.com"

[features]
food_ops = true
food_takeaway = true
crypto_payments = false

[server]
admin_email = "ops@myrestaurant.com"
```

### Fulfilment Strategy Port

One engine supports five fulfilment methods via a pluggable strategy:

| Method | Status | Use Case |
|--------|--------|----------|
| `Shipment` | Stable | Traditional parcel delivery (admin-manual) |
| `Collection` | Stable | Takeaway: order → pay → ready → collected |
| `Dispatch` | Stable | Last-mile delivery with PostGIS rider assignment |
| `Machine` | Scaffold | Vending machine dispense |
| `Locker` | Scaffold | Food locker deposit + pickup |

### Domain Events (Transactional Outbox)

Every state change (order paid, dispatched, collected) emits a domain event in the same transaction. The `EventPublisher` worker relays to the realtime hub for WebSocket fan-out.

```
Order Created → order.created → WS → kitchen board
Payment Confirmed → order.paid → WS + FCM push
Ready for Collection → order.ready_for_collection → WS → collection queue
Collected → order.collected → WS → order status
```

### Multi-Brand Architecture

One engine binary supports N brands via `BrandConfig` feature gates:
- `food_ops` / `food_takeaway`: food-ops vertical
- `food_delivery`: dispatch + riders
- `crypto_payments`, `subscriptions`, `b2b_orders`: optional commerce modes
- Each brand gets its own `brand.toml` with identity, feature gates, and shipping zones

### Automatic Promotions (`resolve_active_promotion`)

A layered, codeless promotion engine resolved from `brand.toml` at order
time — no promo codes required for the base layers:

| Layer | Priority | Shape |
|-------|----------|-------|
| Holiday calendar | Highest | Date-windowed campaigns (Black Friday, seasonal) with per-tier spend thresholds |
| Standing ladder | Next | Progressive spend tiers (e.g. 10% at £150+, 15% at £300+), optional free-shipping waiver |
| Legacy rule | Fallback | The original single sitewide rule |

- The winning layer's tiers decide the discount, the shipping waiver, and
  the credit-back percentage; higher layers override lower ones for their
  window.
- Typed promo codes **stack multiplicatively** on top (50% auto + 10%
  code = 55% total, never 60% additive).
- `POST /api/v1/orders/validate` returns the same resolution read-only
  (`promotion: { discount, label, free_shipping }`) — carts quote exactly
  what the engine will charge, with zero stock reservation.
- Resolution is pure and deterministic: same config + subtotal + instant
  → same result.

---

## Testing

```bash
# Unit tests (1075 across the workspace, 0 in production code)
cargo test --workspace --lib

# Property-based tests (Money, pagination)
cargo test -p ecom-core --test property_tests

# Miri (memory safety verification on ecom-core)
cargo +nightly miri test -p ecom-core --lib
```

**Testing culture:**
- **proptest** for Money and pagination (unique in commerce)
- **insta** for snapshot testing (JSON responses, order shapes)
- **wiremock** for HTTP mocking (payment integrations)
- **Miri** for UB detection on ecom-core
- `unsafe_code = deny` workspace-wide

---

## Security

- `unsafe_code = deny`: no unsafe anywhere (guaranteed by Rust compiler)
- Admin zone structural guard: fails closed, belt + suspenders
- CSRF double-submit protection with exempt paths
- Admission control: load-shedding at 64 concurrent requests (configurable)
- Pool starvation guards: `statement_timeout` + `idle_in_transaction_session_timeout`
- Payment idempotency: memory fast-path + durable DB claim (prevents duplicate orders)
- Supply chain: `deny.toml` license allowlist, `cargo audit`, advisory suppression

---

## Comparison to Industry Standards

### FAANG
- ✓ Observability (Prometheus metrics, structured tracing, correlation IDs, circuit breakers)
- ✓ Graceful degradation (Redis→memory fallbacks, admission control)
- ✓ Feature flags (BrandConfig.features with admin panel)
- ✗ Multi-region (single-region for now; Redis hub enables multi-replica)

### ECN (Electronic Communications Network)
- ✓ Exactly-once intake via idempotency-keys
- ✓ CAS state machines for payment transitions (atomic winner-takes-effects)
- ✓ Domain event outbox with ordering guarantees

### HFT (High-Frequency Trading)
- ✓ Memory safety (`unsafe = deny` + Miri)
- ✓ Load shedding (admission control, 429 + Retry-After)
- ✓ Pool starvation guards (`statement_timeout`, `idle_in_tx_timeout`)
- ✗ Deterministic latency (Tokio async, not RTOS)

### Defense
- ✓ Supply chain: `deny.toml` + `cargo audit`
- ✓ Zero secrets in code (env-only, redacted Debug)
- ✓ Air-gappable (no cloud dependency)
- ✗ No SBOM generation, no formal verification, no pentest docs

---

## Project Structure

```
ecom-engine/
├── crates/
│   ├── ecom-core/        # Domain types, Money, IDs, pagination, BrandConfig
│   ├── ecom-auth/        # Tokens, sessions, MFA, API keys, policies
│   ├── ecom-db/          # SQLx repositories, migrations, schema patches
│   ├── ecom-http/        # Axum routes, middleware, ports, adapters, state, config
│   ├── ecom-wallet/      # HD wallet (BIP32/39, BTC/ETH/SOL/Tron), WASM
│   ├── ecom-email/       # Resend client, Tera templates
│   ├── ecom-worker/      # Background workers, job queue, event publisher
│   ├── ecom-realtime/    # Topic hub, WS fan-out, Redis Streams
│   ├── ecom-notify/      # Push port (FCM/APNs), log adapter
│   ├── ecom-fulfilment/  # Fulfilment strategy port (trait)
│   ├── ops-dispatch/     # Food-ops: riders, zones, CAS, PostGIS
│   ├── ops-devices/      # Food-ops: device identity, commands, telemetry
│   └── ops-vendor/       # Food-ops: vendors, exact-decimal commissions
├── docs/                 # Runbooks, drift procedures
├── scripts/              # Load testing, lints, pinned deps
└── fuzz/               # fuzz targets: brand.toml, order DTO, promotions
```

---

## License

**GPLv3** (the canonical text in `LICENSE`): free to use, modify, and self-host. Commercial enterprise features (RBAC, SSO, audit) are available under a separate commercial license. A plugin exception is deliberately *not* granted yet — it is an ecosystem instrument that should be drafted by counsel when there is an ecosystem to serve; the current grant is the plain, unambiguous GPLv3.

See [LICENSE](./LICENSE) for details.

---

## Contributing

See [CONTRIBUTING.md](./CONTRIBUTING.md) for the contribution workflow.

**Quick start for contributors:**
1. Fork + clone
2. `cargo test --workspace --lib` (must pass)
3. `cargo clippy --workspace -- -D warnings` (must pass)
4. Make changes, add tests
5. PR against `main`

---

## Acknowledgments

Built with ❤️ by [Kiln](https://kiln.example): the software company that powers [KP](https://kp_ecom.example) and [Homebite](https://homebite.example).
