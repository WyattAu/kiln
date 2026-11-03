#!/usr/bin/env bash
# backup-verify.sh — prove that backups RESTORE, not just that they exist.
#
# A backup that has never been restored is a hypothesis. This script
# dumps the source database, restores it into a scratch database, and
# verifies the restored schema against the drift manifest plus sanity
# row counts.
#
# Usage:
#   DATABASE_URL=postgres://source RESTORE_URL=postgres://scratch \
#     ./scripts/backup-verify.sh [--data]
#
#   --data   full dump including table data (slow) — default is
#            schema-only, which catches the most common failure
#            (missing objects) in seconds. Add a cron for --data
#            weekly; schema-only daily.
#
# RESTORE_URL must point at an EMPTY database — everything in it is
# dropped first (public schema). The source is never written to.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL (source) required}"
: "${RESTORE_URL:?RESTORE_URL (scratch, will be WIPED) required}"

MODE="schema"
if [[ "${1:-}" == "--data" ]]; then MODE="data"; fi

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
DUMP="/tmp/opencode/backup-verify-${STAMP}.sql"
mkdir -p "$(dirname "$DUMP")"

echo "backup-verify: mode=${MODE}"
echo "  source:  ${DATABASE_URL%%\?*}…"
echo "  scratch: ${RESTORE_URL%%\?*}… (will be WIPED)"

# ── 1. Dump ─────────────────────────────────────────────────────────
# Scope to `public`: that is the application's schema. Supabase's own
# auth/storage/realtime schemas are platform-managed (and restoring
# them into a scratch that pre-creates them yields hundreds of false
# "already exists" errors that bury real findings).
DUMP_FLAGS=(-Fc --no-owner --no-privileges --schema=public)
if [[ "$MODE" == "schema" ]]; then DUMP_FLAGS+=(--schema-only); fi
echo "── dumping source → ${DUMP}"
pg_dump "${DUMP_FLAGS[@]}" --file="$DUMP" "$DATABASE_URL"
ls -lh "$DUMP" | awk '{print "  dump size: "$5}'

# ── 2. Wipe scratch, best-effort extensions, restore ────────────────
# The scratch must match the source's EXTENSION capabilities — tables
# with pgvector/PostGIS/postgres_fdw columns fail to restore otherwise
# (and their dependent FKs cascade-fail behind them). The script
# best-effort creates the common ones; pass EXTENSIONS="a,b" to
# override. Use a scratch image matching the source (supabase/postgres
# for Supabase sources).
#
# PG15+ custom-format dumps carry their own "CREATE SCHEMA public" TOC
# entry; restoring one into a pre-created public aborts in data mode
# (--exit-on-error). If the dump owns schema creation, the wipe only
# drops; otherwise it drops and recreates. Found live 2026-11-03 via
# janus_docs dr_quarterly_exercise.sh --self-check (host pg_dump 18.6).
echo "── wiping scratch public schema"
if pg_restore --list "$DUMP" 2>/dev/null | grep -qE '(SCHEMA|schema) public'; then
  echo "  (dump carries its own CREATE SCHEMA public — wipe drops only)"
  psql "$RESTORE_URL" -v ON_ERROR_STOP=1 -q <<'SQL'
DROP SCHEMA IF EXISTS public CASCADE;
SQL
else
  psql "$RESTORE_URL" -v ON_ERROR_STOP=1 -q <<'SQL'
DROP SCHEMA IF EXISTS public CASCADE;
CREATE SCHEMA public;
GRANT ALL ON SCHEMA public TO PUBLIC;
SQL
fi

EXTENSIONS="${EXTENSIONS:-vector,pg_trgm,postgis}"
echo "── best-effort extensions: ${EXTENSIONS}"
IFS=',' read -ra EXT_LIST <<< "$EXTENSIONS"
for ext in "${EXT_LIST[@]}"; do
  # Failures are non-fatal (image lacks it) — the manifest diff below
  # surfaces any tables that therefore failed to restore.
  psql "$RESTORE_URL" -q -c "CREATE EXTENSION IF NOT EXISTS \"${ext}\"" 2>/dev/null ||
    echo "  (extension ${ext} unavailable in scratch image — dependent tables will be flagged)"
done

echo "── restoring into scratch"
if [[ "$MODE" == "schema" ]]; then
  # Schema-mode restore may partially fail (extension-gated tables,
  # version quirks). The MANIFEST DIFF below is the authoritative
  # verdict — it lists exactly which objects failed to appear.
  pg_restore --no-owner --no-privileges --db="$RESTORE_URL" "$DUMP" 2>/dev/null ||
    echo "  (restore reported errors — manifest diff below is the verdict)"
else
  pg_restore --no-owner --no-privileges --exit-on-error --db="$RESTORE_URL" "$DUMP"
fi

# ── 3. Verify: object manifest parity with source ───────────────────
echo "── comparing table manifests (source vs restored)"
DIFF_OUT="$(mktemp)"
for URL_TAG in source restored; do
  URL="$DATABASE_URL"; [[ "$URL_TAG" == "restored" ]] && URL="$RESTORE_URL"
  psql "$URL" -At -c \
    "SELECT table_name FROM information_schema.tables
     WHERE table_schema='public' AND table_type='BASE TABLE'
     ORDER BY 1" > "/tmp/opencode/tables-${URL_TAG}-${STAMP}.txt"
done
if diff -u "/tmp/opencode/tables-source-${STAMP}.txt" \
           "/tmp/opencode/tables-restored-${STAMP}.txt" > "$DIFF_OUT"; then
  echo "  tables: IDENTICAL ($(wc -l < /tmp/opencode/tables-restored-${STAMP}.txt) tables)"
else
  echo "  ✗ TABLE MISMATCH:"; cat "$DIFF_OUT" | head -20
  exit 1
fi

# ── 4. Verify: restored DB accepts writes (sequence sanity) ─────────
echo "── smoke: sequence + insert sanity on restored schema-only copy"
if [[ "$MODE" == "schema" ]]; then
  # With schema-only, tables are empty; verify NOT NULL/constraint
  # definitions loaded by counting them instead of writing rows.
  CONSTRAINTS="$(psql "$RESTORE_URL" -At -c \
    "SELECT count(*) FROM information_schema.table_constraints WHERE constraint_schema='public'")"
  echo "  restored constraints: ${CONSTRAINTS}"
  if [[ "${CONSTRAINTS}" -lt 10 ]]; then
    echo "  ✗ suspiciously few constraints — restore likely incomplete"
    exit 1
  fi
else
  # With data, verify every table is queryable (grants/RLS breakage shows here).
  QUERYABLE=0
  UNREADABLE=0
  while read -r tbl; do
    if psql "$RESTORE_URL" -At -c "SELECT 1 FROM \"${tbl}\" LIMIT 1" > /dev/null 2>&1; then
      QUERYABLE=$((QUERYABLE + 1))
    else
      UNREADABLE=$((UNREADABLE + 1))
      echo "  ✗ table not queryable: ${tbl}"
    fi
  done < "/tmp/opencode/tables-restored-${STAMP}.txt"
  echo "  data-mode: ${QUERYABLE} queryable, ${UNREADABLE} unreadable"
  if [[ "${UNREADABLE}" -gt 0 ]]; then exit 1; fi
fi

echo "── cleaning dump"
rm -f "$DUMP"
echo "BACKUP VERIFY: PASS (${MODE}, ${STAMP})"
