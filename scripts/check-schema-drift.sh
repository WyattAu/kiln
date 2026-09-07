#!/usr/bin/env bash
# check-schema-drift.sh — verify a database has every object the code queries.
#
# Long-lived deployments apply schema via boot patches (ecom-db/src/lib.rs)
# because the sqlx chain stalls at a checksum mismatch; fresh deployments get
# everything from the migration chain. Both paths must converge on the same
# object set — this script is the auditor.
#
# Usage:
#   DATABASE_URL='postgresql://...' ./scripts/check-schema-drift.sh
#
# Read-only (information_schema/pg_catalog probes). Exit 1 on any gap.
set -euo pipefail

: "${DATABASE_URL:?DATABASE_URL must be set (or exported)}"
PSQL="${PSQL:-psql}"

# Every table the repositories query. Append here when adding tables.
TABLES=(
  vendors vendor_commission_entries niftipay_payments fena_payments
  gdpr_audit consent_events domain_events menu_item_ops
  customer_quant_scores store_credit_accounts store_credit_transactions
  promo_codes promo_code_usages checkout_sessions order_attribution
  email_log notification_queue loyalty_accounts inventory_movements
)

# (table, column) pairs for columns added outside the base CREATE TABLE.
COLUMNS=(
  "products vendor_id"
  "orders vendor_id"
  "users vendor_id"
  "orders invoice_number"
  "orders locker_site_id"
  "batches constituents"
  "batches deleted_at"
  "product_variants is_vegetarian"
  "product_variants allergens"
  "store_credit_transactions order_id"
  "subscriptions updated_at"
)

# Enum values the auth layer can encounter.
ENUMS=("user_role vendor_staff" "user_role rider")

fail=0
for t in "${TABLES[@]}"; do
  if [ "$("$PSQL" "$DATABASE_URL" -tAc "SELECT to_regclass('public.$t') IS NOT NULL")" != "t" ]; then
    echo "MISSING TABLE: $t"; fail=1
  fi
done
for pair in "${COLUMNS[@]}"; do
  read -r tbl col <<<"$pair"
  n=$("$PSQL" "$DATABASE_URL" -tAc "SELECT COUNT(*) FROM information_schema.columns WHERE table_name='$tbl' AND column_name='$col'")
  if [ "$n" = "0" ]; then echo "MISSING COLUMN: $tbl.$col"; fail=1; fi
done
for pair in "${ENUMS[@]}"; do
  read -r typ val <<<"$pair"
  n=$("$PSQL" "$DATABASE_URL" -tAc "SELECT COUNT(*) FROM pg_enum e JOIN pg_type t ON t.oid=e.enumtypid WHERE t.typname='$typ' AND e.enumlabel='$val'")
  if [ "$n" = "0" ]; then echo "MISSING ENUM VALUE: $typ.$val"; fail=1; fi
done
if [ "$fail" = "0" ]; then echo "schema drift check: OK"; fi
exit $fail
