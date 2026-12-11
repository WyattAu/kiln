# Quickstart: a new brand in an afternoon

Everything below uses tools that ship with the engine repository.

## 1. Generate the brand repository

```bash
scripts/new-brand.sh my-brand "My Brand" mybrand.example "My Brand Ltd" "What we sell"
```

Produces `my-brand_ecom/`:

| Path | Purpose |
|---|---|
| `Cargo.toml` | workspace; pins the engine via `ENGINE_TAG` (default `v1.2.0`) |
| `api/src/main.rs` | composition root: DB pool, migrations, workers, HTTP router |
| `brand.toml` | identity, theme palettes, fonts, feature flags, locales, currency, shipping, payments, legal, SEO |
| `Dockerfile` | cargo-chef build, chainguard runtime |
| `render.yaml` | Render service with env vars (`DATABASE_URL`, `JWT_SECRET`, `ADMIN_EMAIL`, `CORS_ORIGINS`, `PUBLIC_BASE_URL`) |
| `README.md` | go-live checklist (DNS, TLS, payments, email, backups) |

The TOML files are validated at generation time; the generator fails if
placeholders survive.

## 2. Configure

Edit `brand.toml`: palettes and fonts (theme), `[features]` flags
(customer accounts, blog, reviews, subscriptions, abandoned cart,
GDPR tools, GoCardless), `[localization]` locales and prefixing,
`[currency]`, `[shipping]`, `[payments].crypto_coins`, `[legal]`,
`[seo]`. Every value is read by the kernel; nothing is dead config.

## 3. Run

```bash
cd my-brand_ecom
DATABASE_URL=postgres://... ADMIN_EMAIL=admin@mybrand.example \
JWT_SECRET=... CORS_ORIGINS=https://mybrand.example \
PUBLIC_BASE_URL=https://mybrand.example cargo run --release
```

Migrations and schema patches apply on boot. First login uses
`ADMIN_EMAIL`; change the password immediately.

## 4. Deploy

`render.yaml` declares the service; set the secret env vars in the
Render dashboard, then `git push` (or `bootstrap-brand-repos.sh` to
create the Forgejo org/repo first).

## 5. Operate

- Backups: schedule `scripts/backup-verify.sh` (schema daily, `--data`
  weekly) against the production `DATABASE_URL` and a scratch database.
  A backup that has never been restored is a hypothesis.
- DR: see the runbook in `docs/`; restore paths are exercised quarterly.
- Feature flags: `[features]` in `brand.toml`, runtime overrides in the
  `feature_overrides` table.
