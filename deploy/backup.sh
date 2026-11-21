#!/usr/bin/env bash
# Janus brand backup — pg_dump + ClickHouse schema, gzip, retention.
# Cron: 15 3 * * *  /opt/<brand>/deploy/backup.sh >> /var/log/janus-backup.log 2>&1
#
# Env (from /opt/<brand>/env or the cron environment):
#   POSTGRES_DB, POSTGRES_PASSWORD   (matches compose)
#   BACKUP_DIR   (default /opt/<brand>/backups)
#   KEEP_DAILY   (default 14)
#   OFFSITE_RCLONE  (optional: rclone remote:path for offsite copy)
set -euo pipefail

BACKUP_DIR="${BACKUP_DIR:-/opt/brand/backups}"
KEEP_DAILY="${KEEP_DAILY:-14}"
STAMP="$(date +%Y%m%d-%H%M%S)"
mkdir -p "$BACKUP_DIR"

# Postgres: full logical dump through the localhost-published port.
PGPASSWORD="${POSTGRES_PASSWORD:?}" pg_dump \
  -h 127.0.0.1 -U postgres -d "${POSTGRES_DB:?}" \
  --format=custom --file "$BACKUP_DIR/pg-$STAMP.dump"

# ClickHouse: schema + mirrored tables (small; analytics is rebuildable).
if curl -sf -m 5 'http://127.0.0.1:8123/' --data-binary 'SHOW TABLES FROM analytics' >/dev/null 2>&1; then
  curl -s 'http://127.0.0.1:8123/' --data-binary \
    'SELECT * FROM orders_mirror FINAL FORMAT TSV' \
    > "$BACKUP_DIR/ch-orders-$STAMP.tsv"
fi

# Retention: keep the newest KEEP_DAILY dumps.
ls -1t "$BACKUP_DIR"/pg-*.dump | tail -n +"$((KEEP_DAILY + 1))" | xargs -r rm -f

# Offsite (optional): rclone copy keeps it out of the blast radius.
if [ -n "${OFFSITE_RCLONE:-}" ]; then
  rclone copy "$BACKUP_DIR/pg-$STAMP.dump" "$OFFSITE_RCLONE"
fi

echo "backup ok: pg-$STAMP.dump"
