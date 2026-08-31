# Contributing to Kiln

Thank you for your interest in contributing to Kiln! This document describes how to get started.

## Quick Start

```bash
# Clone the repo
git clone https://forgejo.wyattau.com/Kiln/ecom-engine.git
cd ecom-engine

# Run tests (must pass before any PR)
cargo test --workspace --lib
cargo clippy --workspace -- -D warnings

# Make changes, add tests, verify locally, then submit a PR
```

## Development Setup

### Prerequisites
- Rust 1.85+ (edition 2024)
- PostgreSQL 16+ (with PostGIS for food-ops)
- Redis (optional — falls back to in-memory)

### Local Development
```bash
# Run the engine
cargo run -p homebite-server  # uses brand.toml in CWD

# Run with a specific brand
DATABASE_URL=... cargo run -p homebite-server
```

### Testing
```bash
# Unit tests (667+ tests, 0 in production code)
cargo test --workspace --lib

# Property-based tests
cargo test -p ecom-core --test property_tests

# Clippy (CI-enforced: -D warnings)
cargo clippy --workspace -- -D warnings

# Format check
cargo fmt --check --all
```

## Code Style

- **Rust edition 2024**, `rust-version = "1.85"`
- **`unsafe_code = deny`** workspace-wide
- **`missing_docs = warn`** (ecom-db and ecom-http allow exceptions)
- Clippy: `pedantic` + `nursery` at warn level
- `.rustfmt.toml`: `style_edition = "2024"` only

## Architecture Rules

1. **Port traits** for persistence (not direct SQLx in handlers)
2. **Adapters** delegate to concrete repositories
3. **Money** = `ecom_core::Money` only — never `f64` for currency
4. **State machine** transitions via canonical `OrderStatus::transition_to`
5. **Feature gates** via `BrandConfig.features` (no runtime feature detection)

## Pull Request Process

1. Fork + clone
2. Create a feature branch (`feat/my-feature`)
3. Make changes with tests
4. `cargo test --workspace --lib` passes
5. `cargo clippy --workspace -- -D warnings` passes
6. `cargo fmt --check --all` passes
7. Open PR against `main`
8. CI runs automatically (fmt → clippy → test → build)

## What Makes a Good Contribution

- **Fixes a bug** with a regression test
- **Adds a feature** with documentation and tests
- **Improves performance** with benchmarks
- **Improves docs** with real-world examples
- **Adds a fulfilment strategy** for a new delivery mode
- **Adds a payment integration** following the existing patterns

## What We Don't Accept

- Changes that break the API contract (OpenAPI paths)
- `unsafe` code (unless absolutely necessary and Miri-verified)
- Changes without tests
- PRs that modify the database schema without migration + patch
- Features that only benefit one brand (they should be configurable via BrandConfig)

## License

Contributions are licensed under GPLv3 + plugin exception. By submitting a PR, you agree to dual-license your code under GPLv3 and the commercial license.

---

Built with ❤️ by [Kiln](https://kiln.example).
