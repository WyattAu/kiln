# Coverage Measurement Guide

## Prerequisites

```bash
# Install cargo-tarpaulin (requires nightly Rust)
rustup toolchain install nightly
cargo install cargo-tarpaulin
```

## Running Coverage

### Engine (Kiln/ecom-engine)
```bash
cd Kiln/ecom-engine
cargo tarpaulin --workspace --out Html --output-dir coverage/ --config tarpaulin.toml
```

This generates `coverage/tarpaulin-report.html` with line + expression coverage.

### Frontend (apps/web)
```bash
cd apps/web
bun run test -- --coverage
```

Requires `@vitest/coverage-v8` installed. Generates coverage in `coverage/` directory.

## Expected Baseline

| Component | Expected Coverage | Notes |
|-----------|------------------|-------|
| ecom-core | 70-80% | Pure logic, well-tested |
| ecom-db | 30-50% | SQL queries need integration tests |
| ecom-http | 40-60% | Route handlers need integration tests |
| ecom-worker | 30-40% | Workers need mock or integration tests |
| ecom-email | 20-30% | Template rendering, low priority |
| ecom-wallet | 20-30% | Crypto wallet, needs network mocks |
| Frontend | 40-50% | Component tests cover key flows |

## CI Integration

Add to `.forgejo/workflows/ci.yml`:
```yaml
coverage:
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v4
    - uses: dtolnay/rust-toolchain@nightly
    - run: cargo install cargo-tarpaulin
    - run: cargo tarpaulin --workspace --out Lcov --output-dir coverage/
    - uses: codecov/codecov-action@v4
      with:
        files: coverage/lcov.info
```
