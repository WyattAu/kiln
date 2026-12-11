# Requirements: kiln

## Measurement tier

MS-1 of the measurement standard (audit 2026-12-09 wave 2). One row per workspace member;
crate boundaries are governed by docs/CRATE_BOUNDARIES.md.

| crate | tier | why | N/A items |
|-------|------|-----|-----------|
| ecom-core | T2 | domain types, money and brand configuration | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-auth | T2 | identity, sessions, MFA and API keys (security) | MS-7 (no distributed binary) |
| ecom-db | T2 | connection pool, migrations and repositories | MS-7 (no distributed binary) |
| ecom-http | T3 | Axum HTTP request path | none |
| ecom-mcp | T2 | MCP tool surface | MS-7 (no distributed binary) |
| ecom-wallet | T2 | HD wallet and address crypto (money-adjacent) | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-email | T2 | email rendering and sending | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-fulfilment | T2 | fulfilment strategy seam | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-identity | T2 | shared identity service | MS-7 (no distributed binary) |
| ecom-notify | T2 | push-notification port | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-realtime | T3 | WS/SSE fan-out hot path | MS-7 (no distributed binary) |
| ecom-import | T2 | merchant migration importer | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ecom-docs-site | T1 | static docs site generator | MS-6 (no service), MS-7 (not distributed), MS-12 (no telemetry) |
| keel-schedules | T2 | effective-dated duty schedule graph | MS-7 (no distributed binary), MS-12 (no telemetry) |
| keel-compliance | T2 | compliance gate blocking PO creation | MS-7 (no distributed binary), MS-12 (no telemetry) |
| keel-pools | T2 | pooled-container cost allocation | MS-7 (no distributed binary), MS-12 (no telemetry) |
| keel-landed-cost | T2 | landed-cost calculator and variance | MS-7 (no distributed binary), MS-12 (no telemetry) |
| ops-devices | T2 | device plane with at-least-once command queue | MS-7 (no distributed binary) |
| ops-dispatch | T2 | dispatch assignment state machine | MS-7 (no distributed binary) |
| ops-service | T2 | trade-services vertical | MS-7 (no distributed binary) |
| ops-vendor | T2 | marketplace and commission splits | MS-7 (no distributed binary) |
| ecom-worker | T2 | background worker (billing, cleanup, email queue) | MS-7 (no distributed binary) |
