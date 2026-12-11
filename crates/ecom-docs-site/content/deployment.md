# Deployment and operations

## Hosting shape

| Piece | Runs on | Notes |
|---|---|---|
| Brand API | Render (Docker, cargo-chef) | `render.yaml` per brand; health check `/api/v1/health` |
| Storefront | Astro static/SSR | per-brand customization from `ecom-frontend` |
| Database | managed PostgreSQL (Supabase or Render) | pgvector required by the migration chain |
| Admin | same API, `/admin/*` routes | admin auth with hardware-key MFA recommended |

## Backups

`scripts/backup-verify.sh` proves backups restore:

```bash
DATABASE_URL=postgres://source RESTORE_URL=postgres://scratch \
  ./scripts/backup-verify.sh          # schema, daily
DATABASE_URL=postgres://source RESTORE_URL=postgres://scratch \
  ./scripts/backup-verify.sh --data   # full, weekly
```

Verifies object-manifest parity, constraint sanity, and (data mode)
per-table queryability. The source is never written to.

## Disaster recovery

Objectives: RPO 0 for transactions (outbox journal + PITR), RTO under
15 minutes (redeploy the brand container from its repo). Full runbook:
`docs/` in the plan repository; restore paths are exercised quarterly
and logged.

## Known fresh-database caveat

The migration runner tolerates failures (production drift survival) and
sqlx aborts at the first failure: a fresh database without `pgvector`
stops at migration `1700000048`. The importer CLI fails loudly on this
(shortfall check, exit 3). Use a pgvector-enabled Postgres image
(`pgvector/pgvector`) for fresh databases.

## Migration tooling

See the [Importer guide](importer.html). The importer generates a JSON
report per run (created/updated/skipped per entity, notes with
unresolved SKUs), which doubles as the migration evidence record.
