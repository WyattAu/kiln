#!/usr/bin/env bash
# ab-allocator.sh — A/B a server binary for RSS + latency.
#
# Usage: ./scripts/ab-allocator.sh /path/to/binary OUT.json [LABEL]
# Boots the binary on port 4433 with render-env, runs the bench,
# samples peak RSS, emits a JSON summary line.
set -euo pipefail
BIN="${1:?binary path}"
OUT="${2:?output json}"
LABEL="${3:-$(basename "$BIN")}"
PORT=4433

cd /home/wyatt/dev/src/git.wyattau.com/homebite/homebite_mono
set -a; source /tmp/opencode/render-env.sh; set +a
# The scratch instance shares Supabase's 15-client session pooler with
# the live prod deployment — cap it low (6+1 listener + prod 10+1 < 15)
# or every request 500s with EMAXCONNSESSION.
export PORT RUST_LOG=warn DB_MAX_CONNECTIONS=6
# The bench script defaults to :4000 — pin it to OUR instance.
export BASE_URL="http://localhost:${PORT}"

# Clear any zombie instance holding our port (previous runs, smoke
# tests). -x = exact process NAME (comm), so this can never match the
# invoking shell's command line.
pkill -x homebite-server 2>/dev/null || true
pkill -x hb-baseline-bin 2>/dev/null || true
pkill -x hb-jemalloc-bin 2>/dev/null || true
sleep 2

"${BIN}" > "/tmp/opencode/ab-${LABEL}.log" 2>&1 &
SRV=$!
trap 'kill ${SRV} 2>/dev/null || true' EXIT
for i in $(seq 1 90); do
  curl -sf -m 2 "http://localhost:${PORT}/health" > /dev/null && break
  sleep 2
done
# Smoke: the bench is meaningless if the API is erroring.
CODE="$(curl -s -o /dev/null -w '%{http_code}' -m 10 "http://localhost:${PORT}/api/v1/products?per_page=1")"
if [[ "${CODE}" != "200" ]]; then
  echo "AB SMOKE FAILED: browse status ${CODE} — see /tmp/opencode/ab-${LABEL}.log"
  kill ${SRV} 2>/dev/null || true
  exit 1
fi

RSS_PEAK_KB=0
(
  while kill -0 ${SRV} 2>/dev/null; do
    KB="$(awk '/VmHWM/{print $2}' "/proc/${SRV}/status" 2>/dev/null || echo 0)"
    (( KB > RSS_PEAK_KB )) && RSS_PEAK_KB=$KB
    sleep 2
  done
) &
SAMPLER=$!

DURATION=1m RPS_TARGET=20 \
  bash -c 'cd /home/wyatt/dev/src/git.wyattau.com/Kiln/ecom-engine && ./scripts/bench-baseline.sh --out "'"$OUT"'"' \
  > "/tmp/opencode/ab-${LABEL}-bench.log" 2>&1 || true

kill ${SAMPLER} 2>/dev/null || true
RSS_PEAK_KB="$(awk '/VmHWM/{print $2}' "/proc/${SRV}/status" 2>/dev/null || echo "${RSS_PEAK_KB}")"
kill ${SRV} 2>/dev/null || true

python3 - "$OUT" "$LABEL" "$RSS_PEAK_KB" <<'EOF'
import json, sys
raw = json.load(open(sys.argv[1]))["metrics"]
def vals(name):
    m = raw[name]
    return m.get("values", m)
def med(name):
    return round(vals(name)["med"], 1)
def p95(name):
    return round(vals(name)["p(95)"], 1)
errs = vals("server_errors")
err_count = errs.get("count", 0) if isinstance(errs, dict) else errs
print(json.dumps({
    "label": sys.argv[2],
    "rss_peak_mb": round(int(sys.argv[3]) / 1024, 1),
    "browse_p50_ms": med("http_req_duration{scenario:menu_browse}"),
    "browse_p95_ms": p95("http_req_duration{scenario:menu_browse}"),
    "order_p50_ms": med("http_req_duration{scenario:order_placement}"),
    "order_p95_ms": p95("http_req_duration{scenario:order_placement}"),
    "server_errors": err_count,
}))
EOF
