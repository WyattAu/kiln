# ecom-engine

Shared e-commerce engine — Rust crates for multi-brand e-commerce platforms.

## Crates

| Crate | Purpose |
|-------|---------|
| `ecom-core` | Domain types, enums, errors, pagination, money, BrandConfig |
| `ecom-db` | PostgreSQL repositories, migrations, schema patches |
| `ecom-http` | Axum routes, middleware, state, port traits, adapters |
| `ecom-wallet` | HD wallet (BIP32/39, BTC/ETH/SOL/Tron) |
| `ecom-email` | Resend client, Tera templates |
| `ecom-worker` | Background workers (payment poller, subscriptions, retention, cart) |

## Usage

Brand repos depend on these crates via git dependency:

```toml
[dependencies]
ecom-http = { git = "https://forgejo.wyattau.com/Kiln/ecom-engine.git" }
ecom-db = { git = "https://forgejo.wyattau.com/Kiln/ecom-engine.git" }
```

## License

UNLICENSED — Proprietary, Kiln Org.
