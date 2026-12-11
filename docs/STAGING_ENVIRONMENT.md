# Staging Environment Guide

## Architecture

```
┌─────────────────┐     ┌──────────────────┐
│   Git Push      │────▶│  Forgejo CI      │
│   (main)        │     │  (lint+test+sec) │
└─────────────────┘     └────────┬─────────┘
                                 │
                    ┌────────────▼────────────┐
                    │   Staging Deploy        │
                    │   (auto on CI pass)     │
                    │                         │
                    │  API: staging.onrender  │
                    │  DB:  supabase-staging  │
                    │  Web: staging.pages.dev  │
                    └────────────┬────────────┘
                                 │
                    ┌────────────▼────────────┐
                    │   Smoke Tests            │
                    │   (manual or automated)  │
                    └────────────┬────────────┘
                                 │
                    ┌────────────▼────────────┐
                    │   Production Promote     │
                    │   (manual trigger)       │
                    │                         │
                    │  API: kp-api.onrender    │
                    │  DB:  supabase-prod      │
                    │  Web: peptide-web        │
                    └─────────────────────────┘
```

## Components

### 1. Staging API (Render)

Create a new Render web service:
- **Name:** `kp-api-staging`
- **Source:** Same Docker image (`wyattau/kp-api:latest`)
- **Environment variables:** Copy from production, but:
  - `DATABASE_URL` → staging Supabase connection string
  - `JWT_SECRET` → different secret from production
  - `PUBLIC_BASE_URL` → `https://kp-api-staging.onrender.com`
  - All payment provider keys → sandbox/test mode

### 2. Staging Database (Supabase)

Create a new Supabase project:
- **Name:** `kp-staging`
- **Region:** Same as production
- **Connection string:** Store as `DATABASE_URL` in staging Render env

Run migrations against staging:
```bash
DATABASE_URL="postgresql://..." sqlx migrate run --source Kiln/ecom-engine/crates/ecom-db/migrations
```

Seed with test data:
```bash
# Run the seed migration
psql "$STAGING_DATABASE_URL" -f Kiln/ecom-engine/crates/ecom-db/migrations/1700000014_seed_blog_posts.sql
psql "$STAGING_DATABASE_URL" -f Kiln/ecom-engine/crates/ecom-db/migrations/1700000034_seed_active_batches_for_top_products.sql
```

### 3. Staging Frontend (Cloudflare Pages)

Create a new Cloudflare Pages project:
- **Name:** `peptide-web-staging`
- **Build command:** `cd apps/web && bun run build`
- **Environment:** `PUBLIC_API_BASE_URL=https://kp-api-staging.onrender.com`

### 4. Deploy Flow

```bash
# 1. Push to main → CI runs
git push origin main

# 2. CI passes → deploy to staging
# (Render webhook auto-deploys on DockerHub push)
curl -X POST "https://api.render.com/deploy/srv-STAGING_ID?key=STAGING_KEY"

# 3. Run smoke tests against staging
curl https://kp-api-staging.onrender.com/api/v1/health
curl https://kp-api-staging.onrender.com/api/v1/products?per_page=1
curl https://kp-api-staging.onrender.com/api/v1/tenant/config

# 4. Promote to production
curl -X POST "https://api.render.com/deploy/srv-d8mli4gk1i2s738sue6g?key=1M5jbIb_WaQ"
cd apps/web && npx wrangler pages deploy dist --project-name=peptide-web
```

## Smoke Test Checklist

After staging deploy, verify:

- [ ] `/api/v1/health` returns `{"status":"ok"}`
- [ ] `/api/v1/products` returns products with images
- [ ] `/api/v1/tenant/config` returns brand config with features
- [ ] `/api/v1/orders/validate` accepts a test cart
- [ ] Admin login works (`/admin`)
- [ ] Payment method tabs render correctly
- [ ] Sitemap accessible at `/sitemap.xml`

## Rollback

### API Rollback
```bash
# Deploy previous Docker image tag
docker tag wyattau/kp-api:v1.12.4 wyattau/kp-api:rollback
docker push wyattau/kp-api:rollback
curl -X POST "https://api.render.com/deploy/srv-d8mli4gk1i2s738sue6g?key=1M5jbIb_WaQ"
```

### Database Rollback
```bash
# Supabase PITR (Point-in-Time Recovery)
# Available in Supabase dashboard → Database → Backups
```

### Frontend Rollback
```bash
# Cloudflare Pages → Deployments → Rollback to previous
```
