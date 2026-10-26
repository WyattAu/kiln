#!/usr/bin/env bash
# Authoritative local gate for ecom-engine.
#
# WHY THIS EXISTS
# ---------------
# Three separate times, a gate run reported success while measuring something
# other than the tree as it stood:
#
#   1. The working tree was mutated mid-build (splitting a commit by reverting
#      lib.rs). The suite still went green -- 812/812 -- because the 33
#      affected tests were never compiled in. Only the COUNT revealed it.
#   2. The per-crate test inventory in AGENTS.md was hand-maintained and had
#      drifted (ecom-core listed as 227, actually 209).
#   3. `cargo clippy --workspace` does not build examples, so two real
#      warnings were invisible to the canonical gate.
#
# So this script does not just run the commands. It binds the result to
# evidence:
#
#   - fingerprints the tree before and after; if anything changed, the run is
#     reported INVALID rather than passed, because a green suite that did not
#     measure this tree is not evidence about this tree.
#   - measures the real test count and diffs it against AGENTS.md.
#   - runs clippy over --all-targets, so examples and tests are covered.
#   - provisions and tears down its own scratch Postgres for the chain tests.
#
# Usage:
#   scripts/gate.sh                 # everything
#   scripts/gate.sh --fast          # skip the live-DB chain tests
#   scripts/gate.sh --from clippy   # resume at a phase
#   scripts/gate.sh --list          # print phases and exit
#
# Exit codes: 0 pass, 1 fail, 2 INVALID (tree changed mid-run), 3 usage.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
ROOT="$PWD"

# ── configuration ───────────────────────────────────────────────────────────

STATE_FILE="docs/loop-state.json"
AGENTS_MD="AGENTS.md"
PG_CONTAINER="gate-pg"
PG_PORT="${GATE_PG_PORT:-5599}"
PG_IMAGE="pgvector/pgvector:pg16"
# Share the repo's target dir by default. An isolated one (GATE_TARGET_DIR=...)
# is available for CI or for a paranoid run, but it is NOT the default: a cold
# rebuild of this dependency tree costs tens of minutes, and a gate too slow to
# run is a gate nobody runs — which is the exact failure this script exists to
# prevent. Cargo already locks per-artifact, so concurrent sessions are safe.
export CARGO_TARGET_DIR="${GATE_TARGET_DIR:-${CARGO_TARGET_DIR:-$ROOT/target}}"

# ── output helpers ──────────────────────────────────────────────────────────

if [[ -t 1 ]]; then
  R=$'\033[31m'; G=$'\033[32m'; Y=$'\033[33m'; B=$'\033[1m'; N=$'\033[0m'
else
  R=""; G=""; Y=""; B=""; N=""
fi

phase() { printf '\n%s══ %s %s\n' "$B" "$1" "$N"; }
info()  { printf '   %s\n' "$1"; }
pass()  { printf '   %s✓%s %s\n' "$G" "$N" "$1"; }
fail()  { printf '   %s✗%s %s\n' "$R" "$N" "$1"; }
warn()  { printf '   %s!%s %s\n' "$Y" "$N" "$1"; }

FAILED_PHASES=()
SKIPPED_PHASES=()

record_fail() { FAILED_PHASES+=("$1"); fail "$2"; }

# ── tree fingerprint ────────────────────────────────────────────────────────
#
# Covers tracked files (any content, staged or not) plus untracked non-ignored
# files. Ignored paths (target/, .git/) are excluded so this stays fast.
#
# If this differs between the start and end of a run, some tool or human
# changed the tree while the gate was measuring it, and every result in
# between is suspect.

fingerprint() {
  git ls-files -co --exclude-standard -z 2>/dev/null \
    | sort -z \
    | xargs -0 -r sha256sum 2>/dev/null \
    | sha256sum \
    | cut -d' ' -f1
}

# ── phase list ──────────────────────────────────────────────────────────────

PHASES=(
  "fingerprint"
  "fmt"
  "clippy"
  "commerce-only"
  "tests"
  "inventory"
  "docs-style"
  "spec"
  "chain-tests"
  "teardown"
  "verdict"
)

usage() {
  cat <<'EOF'
usage: scripts/gate.sh [--fast] [--from PHASE] [--list]

  --fast         skip live-DB chain tests (fmt, clippy, tests, inventory)
  --from PHASE   resume at PHASE
  --list         print the phase order and exit

phases: fingerprint fmt clippy commerce-only tests inventory docs-style spec chain-tests teardown verdict
EOF
}

FAST=0
FROM="fingerprint"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --fast) FAST=1; shift ;;
    --from) FROM="${2:-}"; shift 2 ;;
    --list) printf '%s\n' "${PHASES[@]}"; exit 0 ;;
    -h|--help) usage; exit 0 ;;
    *) printf 'unknown argument: %s\n' "$1" >&2; usage >&2; exit 3 ;;
  esac
done

started_phase=0
should_run() {
  [[ $started_phase -eq 1 ]]
}
activate() {
  if [[ $started_phase -eq 0 ]]; then
    if [[ "$1" == "$FROM" ]]; then started_phase=1; else return 1; fi
  fi
  return 0
}

# ── 1. fingerprint ──────────────────────────────────────────────────────────

FP_BEFORE=""
FP_AFTER=""

phase "fingerprint"
if activate fingerprint; then
  if [[ -n "$(git status --porcelain 2>/dev/null)" ]]; then
    warn "working tree is dirty — that is fine, but the gate measures it as-is"
  fi
  FP_BEFORE="$(fingerprint)"
  info "tree $FP_BEFORE"
  info "target dir $CARGO_TARGET_DIR"
  if ! git rev-parse --verify HEAD >/dev/null 2>&1; then
    fail "not a git repository"
    exit 1
  fi
  info "HEAD $(git rev-parse --short HEAD)"
  pass "baseline captured"
fi

# ── 2. fmt ──────────────────────────────────────────────────────────────────

if activate fmt; then
  phase "fmt"
  if cargo fmt --all --check; then pass "cargo fmt --all --check"; else
    record_fail fmt "cargo fmt --all --check reported diffs (run: cargo fmt --all)"
  fi
fi

# ── 3. clippy ───────────────────────────────────────────────────────────────
#
# --all-targets, deliberately. The workspace CI runs without it, which hides
# examples and tests — that gap is how two real warnings survived review.

if activate clippy; then
  phase "clippy"
  if cargo clippy --workspace --all-targets --locked 2>&1 | tee /tmp/gate-clippy.log \
     | grep -qE '^(error|warning)(\[|:)'; then
    grep -E '^(error|warning)(\[|:)' /tmp/gate-clippy.log | sort -u | head -20 | sed 's/^/   /'
    record_fail clippy "clippy emitted diagnostics (full log: /tmp/gate-clippy.log)"
  else
    pass "clippy --workspace --all-targets is clean (0 warnings, 0 errors)"
  fi
fi

# ── 4. commerce-only compile ────────────────────────────────────────────────
#
# Food-ops verticals must not leak into a commerce-only build. The engine
# crate must compile with no default features.

if activate commerce-only; then
  phase "commerce-only"
  if cargo check -p ecom-http --no-default-features --locked >/tmp/gate-commerce.log 2>&1; then
    pass "ecom-http compiles without default (food-ops) features"
  else
    tail -20 /tmp/gate-commerce.log | sed 's/^/   /'
    record_fail commerce-only "commerce-only build failed (/tmp/gate-commerce.log)"
  fi
fi

# ── 5. unit + protocol tests ────────────────────────────────────────────────
#
# Counts are captured, not just the exit status: a green run whose count
# differs from what the tree should produce is the signature of the
# mid-build-mutation bug this script exists to catch.

if activate tests; then
  phase "tests"
  # FULL scope, deliberately: --lib alone let two red integration tests
  # (FX truncation, discount rounding) sit masked behind fail-fast
  # cancellation for cycles (cycle 12, iteration 1). The integration
  # binaries are part of the suite.
  if cargo nextest run --workspace --locked --no-fail-fast 2>&1 | tee /tmp/gate-tests.log \
       | tail -5 | sed 's/^/   /'; then
    LIB_TOTAL="$(grep -oE '[0-9]+ tests run' /tmp/gate-tests.log | tail -1 | grep -oE '^[0-9]+' || true)"
    LIB_FAILED="$(grep -oE '[0-9]+ failed' /tmp/gate-tests.log | tail -1 | grep -oE '^[0-9]+' || echo 0)"
    pass "workspace suite (lib + integration binaries): ${LIB_TOTAL:-?} tests, ${LIB_FAILED:-0} failed"
    [[ "${LIB_FAILED:-0}" != "0" ]] && record_fail tests "workspace suite had failures"
  else
    record_fail tests "workspace suite failed (/tmp/gate-tests.log)"
    LIB_TOTAL=""
    LIB_FAILED="unknown"
  fi

  # The MCP protocol suite needs its `testing` feature and is not part of --lib.
  if cargo nextest run -p ecom-mcp --all-features --locked 2>&1 | tee /tmp/gate-mcp.log \
       | grep -E "Summary" | sed 's/^/   /'; then
    MCP_TOTAL="$(grep -oE '[0-9]+ tests run' /tmp/gate-mcp.log | tail -1 | grep -oE '^[0-9]+' || true)"
    pass "MCP protocol + unit suite: ${MCP_TOTAL:-?} tests"
  else
    record_fail tests "MCP suite failed (/tmp/gate-mcp.log)"
    MCP_TOTAL=""
  fi
fi

# ── 6. inventory drift ──────────────────────────────────────────────────────
#
# AGENTS.md carries a per-crate test inventory. It drifted silently once
# already. This phase measures reality and fails if the document disagrees, so
# it cannot drift again.

if activate inventory; then
  phase "inventory"
  # ONE cargo invocation for the whole workspace, then count per crate from its
  # output. Looping `cargo nextest list -p <crate>` per crate instead costs a
  # test-binary rebuild each time — ten-plus minutes on this dependency tree,
  # which is exactly the "gate too slow to run" failure this script is meant
  # to avoid. One listing, many counts.
  declare -a MEASURED=()
  while read -r crate count; do
    [[ -z "$crate" || -z "$count" ]] && continue
    MEASURED+=("$crate:$count")
  done < <(
    cargo nextest list --workspace --lib --locked 2>/dev/null \
      | grep -E '^[[:alnum:]_-]+ ' \
      | awk '{count[$1]++} END {for (c in count) print c, count[c]}' \
      | sort
  )

  # Parse the AGENTS.md table properly instead of grepping. A previous version
  # grepped for "`crate` | N" and therefore reported crates listed in a
  # combined cell ("`ecom-notify` / `ecom-fulfilment` | 1 / 1") as missing.
  # A gate that cries wolf about correctly-listed crates gets ignored, which is
  # worse than having no gate.
  claimed_table="$(python3 - "$AGENTS_MD" <<'PYEOF'
import re, sys

# Parse the "Test Inventory" markdown table: rows look like
#   | `ecom-http` | 231 | `ops-devices` | 16 |
# and a combined cell may hold several crates and counts:
#   | `ecom-notify` / `ecom-fulfilment` | 1 / 1 |
#
# An earlier version of this script assumed "label, count" inside a single
# cell and therefore parsed NOTHING while still exiting 0 — so the phase
# reported a false pass. Fail loudly instead.
claimed = {}
try:
    text = open(sys.argv[1], encoding="utf-8").read()
except OSError as e:
    print(f"PARSE_ERROR:{e}", file=sys.stderr)
    sys.exit(1)

in_section = False
rows = 0
for line in text.splitlines():
    if line.startswith("## Test Inventory"):
        in_section = True
        continue
    if in_section and line.startswith("## "):
        break
    if not in_section or not line.strip().startswith("|"):
        continue
    cells = [c.strip() for c in line.strip().strip("|").split("|")]
    if all(set(c) <= set("-: ") for c in cells):   # separator row
        continue
    # Walk cells, holding crate names until a numeric cell arrives.
    pending = []
    for cell in cells:
        names = re.findall(r"`([a-z0-9_-]+)`", cell)
        if names:
            pending.extend(names)
            continue
        nums = re.findall(r"(\d+)\s*(?:/\s*(\d+))?", cell)
        flat = []
        for a, b in nums:
            flat.append(a)
            if b:
                flat.append(b)
        # A cell may itself be just a bare number (the left count of a pair).
        if not flat and re.fullmatch(r"\d+", cell):
            flat = [cell]
        if flat and pending:
            if len(flat) < len(pending):
                print(
                    f"PARSE_ERROR: row has {len(pending)} crates but {len(flat)} counts: {line}",
                    file=sys.stderr,
                )
                sys.exit(1)
            for name, n in zip(pending, flat):
                claimed[name] = n
            pending = []
            rows += 1

if not claimed:
    print("PARSE_ERROR: no crate/count pairs found in the Test Inventory table",
          file=sys.stderr)
    sys.exit(1)

for k in sorted(claimed):
    print(f"{k}:{claimed[k]}")
PYEOF
)" || {
      warn "could not parse the test inventory table out of $AGENTS_MD"
      record_fail inventory "inventory table is unreadable — the gate cannot verify it"
      claimed_table=""
    }

  if [[ ${#MEASURED[@]} -eq 0 ]]; then
    warn "could not measure per-crate counts (cargo metadata unavailable)"
    SKIPPED_PHASES+=("inventory")
  elif [[ -z "$claimed_table" ]]; then
    warn "could not read $AGENTS_MD; inventory NOT verified"
    SKIPPED_PHASES+=("inventory")
  else
    drift=0
    missing=0
    for entry in "${MEASURED[@]}"; do
      crate="${entry%%:*}"
      count="${entry##*:}"
      claimed="$(grep -E "^${crate}:" <<<"$claimed_table" | head -1 | cut -d: -f2- || true)"
      if [[ -z "$claimed" ]]; then
        warn "$crate: has $count tests but is NOT listed in $AGENTS_MD"
        missing=1
      elif [[ "$claimed" != "$count" ]]; then
        fail "$crate: $AGENTS_MD says $claimed, actually $count"
        drift=1
      fi
    done
    if [[ $drift -eq 0 && $missing -eq 0 ]]; then
      pass "$AGENTS_MD test inventory matches reality (${#MEASURED[@]} crates checked)"
    elif [[ $drift -ne 0 ]]; then
      record_fail inventory "$AGENTS_MD test inventory is stale — fix the table, do not ignore this"
    else
      record_fail inventory "$AGENTS_MD test inventory is incomplete — add the missing crates"
    fi
  fi
fi

# ── 6c. documentation style: DOC-STYLE rule 1 (no em-dash) ──
#
# [DOC-STYLE.md](https://github.com/WyattAu/engineering-standards) rule 1:
# the em-dash character does not appear in any tracked Markdown document.
# Zero tolerance; the sweep procedure is one sed (see DOC-STYLE §4).

phase "docs-style"
DOCS_DIRTY=$(git ls-files -- '*.md' | xargs -r grep -l -- $'\u2014' 2>/dev/null || true)
if [[ -n "$DOCS_DIRTY" ]]; then
  record_fail docs-style "em-dash found in Markdown documents (DOC-STYLE rule 1, sweep per DOC-STYLE §4): $DOCS_DIRTY"
else
  pass "no em-dash in tracked Markdown documents"
fi

# ── 6b. the Lean spec builds ────────────────────────────────────────────────
#
# The Lean spec (Kiln/ecom-engine-spec, checked out beside this repo) is
# load-bearing: the research loop lands spec-side statements alongside every
# engine change, and a spec that does not build is not a spec. `lake build`
# is seconds warm and catches docstring-syntax breaks that already broke the
# spec repo's HEAD once (a `##` heading inside a `/--` docstring parses as a
# Lean command). Skipped — loudly — when the spec repo is not checked out
# beside the engine or elan is absent, so brand checkouts and Lean-less
# machines still pass the gate.

if activate spec; then
  phase "spec"
  SPEC_DIR="${GATE_SPEC_DIR:-$ROOT/../ecom-engine-spec}"
  if [[ ! -f "$SPEC_DIR/lakefile.toml" ]]; then
    warn "spec repo not found at $SPEC_DIR — skipping (set GATE_SPEC_DIR to override)"
    SKIPPED_PHASES+=("spec")
  elif ! command -v lake >/dev/null 2>&1 && [[ ! -x "$HOME/.elan/bin/lake" ]]; then
    warn "elan/lake not installed — skipping the spec build"
    SKIPPED_PHASES+=("spec")
  else
    export PATH="$HOME/.elan/bin:$PATH"
    if (cd "$SPEC_DIR" && lake build); then
      pass "spec builds ($SPEC_DIR)"
    else
      record_fail "spec" "lake build failed in $SPEC_DIR — a spec that does not build is not a spec"
    fi
  fi
fi

# ── 7. chain tests against a real database ─────────────────────────────────
#
# These are #[ignore]d because they need a live DATABASE_URL. The gate
# provisions its own scratch pgvector instance rather than trusting whatever
# happens to be running locally.

if activate chain-tests; then
  phase "chain-tests"
  if [[ $FAST -eq 1 ]]; then
    warn "skipped (--fast)"
    SKIPPED_PHASES+=("chain-tests")
  else
    docker rm -f "$PG_CONTAINER" >/dev/null 2>&1 || true
    if ! docker run -d --name "$PG_CONTAINER" \
         -e POSTGRES_PASSWORD=g -e POSTGRES_USER=g -e POSTGRES_DB=g \
         -p "127.0.0.1:${PG_PORT}:5432" "$PG_IMAGE" >/dev/null 2>&1; then
      record_fail chain-tests "could not start scratch Postgres (is docker running?)"
    else
      ready=0
      for _ in $(seq 1 30); do
        if docker exec "$PG_CONTAINER" pg_isready -U g -d g >/dev/null 2>&1; then ready=1; break; fi
        sleep 1
      done
      if [[ $ready -ne 1 ]]; then
        record_fail chain-tests "scratch Postgres never became ready"
      else
        docker exec "$PG_CONTAINER" psql -U g -d g -q \
          -c "CREATE EXTENSION IF NOT EXISTS pgcrypto; CREATE EXTENSION IF NOT EXISTS pg_trgm; CREATE EXTENSION IF NOT EXISTS vector;" \
          >/dev/null 2>&1 || true
        export DATABASE_URL="postgres://g:g@127.0.0.1:${PG_PORT}/g"

        # Run one at a time: both chains take advisory locks and will contend.
        if cargo nextest run -p ecom-db --test fresh_chain --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "fresh_chain: migration chain converges with boot patches"
        else
          record_fail chain-tests "fresh_chain failed"
        fi

        if cargo nextest run -p ecom-db --test brand_chain --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "brand_chain: brand chain is idempotent and tamper-aware"
        else
          record_fail chain-tests "brand_chain failed"
        fi

        # Money safety: the over-refund cap must hold under a real race,
        # not just under sequential requests. Runs on the same scratch DB
        # fresh_chain just migrated.
        if cargo nextest run -p ecom-db --test refund_caps --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "refund_caps: concurrent refunds cannot exceed the captured total"
        else
          record_fail chain-tests "refund_caps failed"
        fi

        # Search safety: text changes must drop stale embeddings (and only
        # then), so the backfill worker's NULL-predicate cycle refreshes
        # them. Same scratch DB.
        if cargo nextest run -p ecom-db --test embedding_staleness --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "embedding_staleness: text changes drop vectors, non-text edits do not"
        else
          record_fail chain-tests "embedding_staleness failed"
        fi

        # Lifecycle safety: order status transitions are lifecycle-checked
        # and race-safe. Same scratch DB.
        if cargo nextest run -p ecom-db --test order_lifecycle --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "order_lifecycle: checked transitions refuse backward, terminal, and racy writes"
        else
          record_fail chain-tests "order_lifecycle failed"
        fi

        # Compliance safety: invoice numbers are UK-VAT identity — two
        # invoices can never share a number. Same scratch DB.
        if cargo nextest run -p ecom-db --test invoice_numbers --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "invoice_numbers: duplicate invoice numbers are unrepresentable"
        else
          record_fail chain-tests "invoice_numbers failed"
        fi

        # Fraud safety: the per-user daily aggregate cap query
        # (FRAUD-POSTURE.md Tier 1 item 3) counts by order email, counts
        # in-flight rows like succeeded ones, and respects the UTC-day
        # window. Same scratch DB.
        if cargo nextest run -p ecom-db --test allowance_cap --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "allowance_cap: the daily aggregate counts by email, in-flight included, UTC-day scoped"
        else
          record_fail chain-tests "allowance_cap failed"
        fi

        # Trade-services vertical: gated DDL + exclusion constraint +
        # CAS transitions against a live database (ops-service owns its
        # tables outside the chain — this is their only live coverage).
        if cargo nextest run -p ops-service --test live_schema --locked -- --ignored 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "ops_service live_schema: gated DDL, 23P01, CAS transitions"
        else
          record_fail chain-tests "ops-service live_schema failed"
        fi

        # The advisory-lock regression test added in cycle 2.
        if cargo nextest run -p ecom-db --lib --locked -- --ignored leaves_no_advisory 2>&1 \
             | grep -E "Summary|PASS|FAIL" | sed 's/^/   /'; then
          pass "brand migration lock leaves no stale advisory lock"
        else
          record_fail chain-tests "advisory-lock regression test failed"
        fi

        unset DATABASE_URL
      fi
    fi
  fi
fi

# ── 8. teardown ─────────────────────────────────────────────────────────────

if activate teardown; then
  phase "teardown"
  docker rm -f "$PG_CONTAINER" >/dev/null 2>&1 && info "removed $PG_CONTAINER" || info "no scratch container to remove"
fi

# ── 9. verdict ──────────────────────────────────────────────────────────────

VALIDITY="valid"
if activate verdict; then
  phase "verdict"
  FP_AFTER="$(fingerprint)"

  if [[ -z "$FP_BEFORE" ]]; then
    # Resumed mid-run with --from: no baseline, so we cannot vouch for the tree.
    VALIDITY="unverified"
    warn "no baseline fingerprint (resumed with --from): results NOT bound to a tree state"
  elif [[ "$FP_BEFORE" != "$FP_AFTER" ]]; then
    VALIDITY="invalid"
    fail "TREE CHANGED DURING THE RUN"
    info "before $FP_BEFORE"
    info "after  $FP_AFTER"
    warn "these results do not describe a single tree state and must not be trusted"
    warn "do not edit files while the gate runs; re-run once it finishes"
  else
    pass "tree unchanged for the whole run ($FP_AFTER)"
  fi

  # Machine-readable record for the loop ledger.
  if command -v python3 >/dev/null 2>&1; then
    FP="$FP_AFTER" VALIDITY="$VALIDITY" FAILED="${FAILED_PHASES[*]-}" \
    LIB_TOTAL="${LIB_TOTAL-}" MCP_TOTAL="${MCP_TOTAL-}" \
    python3 - "$STATE_FILE" <<'PYEOF'
import json, os, subprocess, sys
def sh(*a):
    try:
        return subprocess.run(a, capture_output=True, text=True, timeout=20).stdout.strip()
    except Exception:
        return ""
state = {
    "head": sh("git", "rev-parse", "--short", "HEAD"),
    "tree_fingerprint": os.environ.get("FP", ""),
    "validity": os.environ.get("VALIDITY", ""),
    "failed_phases": os.environ.get("FAILED", "").split() if os.environ.get("FAILED") else [],
    "lib_tests": os.environ.get("LIB_TOTAL", ""),
    "mcp_tests": os.environ.get("MCP_TOTAL", ""),
}
os.makedirs(os.path.dirname(sys.argv[1]), exist_ok=True)
with open(sys.argv[1], "w") as f:
    json.dump(state, f, indent=2)
    f.write("\n")
PYEOF
    info "wrote $STATE_FILE"
  fi

  echo
  if [[ ${#SKIPPED_PHASES[@]} -gt 0 ]]; then
    warn "skipped: ${SKIPPED_PHASES[*]}"
  fi

  if [[ ${#FAILED_PHASES[@]} -gt 0 ]]; then
    fail "FAILED phases: ${FAILED_PHASES[*]}"
    exit 1
  fi

  case "$VALIDITY" in
    valid)
      pass "GATE PASS"
      exit 0
      ;;
    unverified)
      warn "GATE PASSED but is UNVERIFIED (no tree baseline)"
      exit 2
      ;;
    *)
      fail "GATE INVALID — the tree moved under the run"
      exit 2
      ;;
  esac
fi
