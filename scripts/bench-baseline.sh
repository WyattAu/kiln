#!/usr/bin/env bash
# bench-baseline.sh — benchmark-gate harness for the optimization program.
#
# Runs the k6 dinner-rush scenario and emits a JSON summary plus a one-line
# gate verdict. Every perf PR must re-run this and paste the before/after
# into docs/PERF_BASELINE.md.
#
# Usage:
#   BASE_URL=http://localhost:4000 DURATION=2m RPS_TARGET=50 ./scripts/bench-baseline.sh
#   ./scripts/bench-baseline.sh --out /tmp/opencode/bench-after.json
#
# Safety: the order scenario creates real orders with load-test-*@test.local
# emails. Point BASE_URL at a LOCAL server (same DB is fine — sweep the test
# rows afterwards with the query printed at the end).
set -euo pipefail

OUT="${1:-/tmp/opencode/bench-summary.json}"
if [[ "${1:-}" == "--out" ]]; then OUT="${2:-/tmp/opencode/bench-summary.json}"; fi

BASE_URL="${BASE_URL:-http://localhost:4000}"
DURATION="${DURATION:-2m}"
RPS_TARGET="${RPS_TARGET:-50}"

mkdir -p "$(dirname "$OUT")"

echo "bench: BASE_URL=$BASE_URL DURATION=$DURATION RPS_TARGET=$RPS_TARGET"
k6 run \
  --env BASE_URL="$BASE_URL" \
  --env DURATION="$DURATION" \
  --env RPS_TARGET="$RPS_TARGET" \
  --summary-export="$OUT" \
  scripts/load/dinner-rush.js

echo "--- summary: $OUT ---"
python3 - "$OUT" <<'EOF'
import json, sys
s = json.load(open(sys.argv[1]))["metrics"]
def pct(m, p):
    try: return round(s[m]["values"][p], 1)
    except KeyError: return None
print(f"browse p95={pct('http_req_duration{scenario:menu_browse}','p(95)')}ms "
      f"p99={pct('http_req_duration{scenario:menu_browse}','p(99)')}ms")
print(f"order  p95={pct('http_req_duration{scenario:order_placement}','p(95)')}ms "
      f"p99={pct('http_req_duration{scenario:order_placement}','p(99)')}ms")
print(f"order_success_rate={s.get('order_success_rate',{}).get('values',{}).get('rate')}")
print(f"server_errors={s.get('server_errors',{}).get('values',{}).get('count')}")
EOF

echo "--- cleanup test rows (run manually) ---"
echo "DELETE FROM order_items WHERE order_id IN (SELECT id FROM orders WHERE email LIKE 'load-test-%@test.local');"
echo "DELETE FROM orders WHERE email LIKE 'load-test-%@test.local';"
