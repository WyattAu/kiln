# R2 media storage — activation runbook

Product images currently live as external URLs (Unsplash) or
`/uploads/…` on the Render disk. The engine ships an `r2`
`STORAGE_BACKEND` (S3-compatible via blobkit) so commissioned food
photography lands in durable object storage instead of an ephemeral
disk. Everything is implemented; only Cloudflare-side activation is
outstanding.

## 1. Enable R2 (one-time, dashboard-only)

API returns `10042 Please enable R2 through the Cloudflare Dashboard`
until this is done:

1. dash.cloudflare.com → account `26966ba2f4b3a12cb750cd615c8d0bcf`
   → **R2 Object Storage** → **Purchase R2** (free tier: 10 GB storage,
   1 M class-A + 10 M class-B ops/month — far above pilot needs).
2. **Create bucket** `homebite-media`, location **EU (euw)**.

## 2. Create S3 credentials

Dashboard → R2 → **Manage R2 API Tokens** → *Create API token* with
**Object Read & Write** scoped to `homebite-media`. This yields:

- Access Key ID
- Secret Access Key

(The account API token used for Pages deploys cannot mint these.)

## 3. Configure Render (service srv-dacnflafngtc73e3s60g)

| Env var | Value |
|---|---|
| `STORAGE_BACKEND` | `r2` |
| `R2_BUCKET` | `homebite-media` |
| `R2_ACCOUNT_ID` | `26966ba2f4b3a12cb750cd615c8d0bcf` |
| `AWS_ACCESS_KEY_ID` | *from token step* |
| `AWS_SECRET_ACCESS_KEY` | *from token step* |

(`blobkit` resolves S3 credentials from the standard AWS env names;
the R2 endpoint is derived from `R2_ACCOUNT_ID` by the engine.)

## 4. Verify

1. Deploy, check `/health/readyz` → healthy (boot fails fast on bad
   R2 config, so healthy implies the bucket is reachable).
2. Admin → product → upload an image → confirm the returned URL serves
   the bytes (`/uploads/…` is engine-served and reads through the R2
   store).

## Notes

- Uploads keep the existing key layout; no DB migration.
- The placeholder→real-image fallback in the web app
  (`apps/web/src/lib/placeholder.ts`) means vendor dishes upgrade to
  real photography as images are uploaded — no coordinated cutover.
- `disk` remains the default backend; `r2` is opt-in per deployment.
