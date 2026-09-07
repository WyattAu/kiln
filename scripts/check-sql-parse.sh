#!/usr/bin/env bash
# SQL parse/plan gate: static SQL strings in Rust sources must be accepted by
# Postgres (parse + plan) against a fully-migrated schema.
#
# WHY: every SQL incident of 2026-08/09 failed at parse/plan time, where
# clippy, unit tests, pg_stat_statements and e2e never look:
#   - MySQL backticks in SSE feed queries (v1.32.0, silent for 8 days)   → 42601
#   - QueryBuilder trailing-VALUES → `VALUES VALUES` (RFM/LTV/quant_desk) → 42601
#   - `SELECT id, id::text … ORDER BY id` ambiguity (42702, v1.61.2)     → 42702
#
# HOW: string literals whose first word is a SQL verb are batched into ONE
# psql session (a spawn per query is minutes of wall-time; one session is
# seconds) as `EXPLAIN <sql>` with marker SELECTs between statements so any
# ERROR line attributes back to its query. Bind placeholders ($1, $2, …)
# become bare NULL: unknown-typed NULL coerces to the context's type, and
# where the type is underivable Postgres raises 42P18 → WARN.
# (PREPARE without an explicit type list rejects parameters outright —
# measured, not assumed.)
#
# HARD RULES:
#   - plain EXPLAIN only. NEVER EXPLAIN ANALYZE (that executes).
#   - the scratch DB must contain no real data. CI-only by design; never
#     point SCRATCH_DATABASE_URL at a database you care about.
#
# Scope + limits (deliberate):
#   - static string literals only. `format!`-assembled SQL (braces) is
#     counted DYNAMIC and skipped — false-positive-proof beats complete;
#     dynamic paths are covered by runtime warn-logs + integration tests.
#   - QueryBuilder::new seed fragments are incomplete by design
#     (push_values completes them) — the QueryBuilder lint owns that class.
#   - statements are validated against the *migrated* schema: run AFTER
#     migrations (intended placement: fresh-chain CI job, post-migration).
#
# Classification:
#   FAIL — anything not listed below (syntax errors, ambiguous ORDER BY,
#          undefined columns, missing non-boot-patch relations, …).
#   WARN — 42P18/42P02 (bind types underivable out of band),
#          42704 (type missing locally, e.g. extension-dependent),
#          42883 (function missing locally, e.g. PostGIS-only),
#          42P01 for tables created only by the ecom-db boot patch.
#
# Usage:
#   check-sql-parse.sh [dirs...]          # default: crates
#   SCRATCH_DATABASE_URL="…psql args…" check-sql-parse.sh
#   SQL_GATE_PSQL="docker exec -i pg psql" SCRATCH_DATABASE_URL="-U x -d y" …
#   CHECK_SQL_PARSE_DRYRUN=1 …            # list candidates, no DB touched
set -euo pipefail

DB_URL="${SCRATCH_DATABASE_URL:-}"
[ -n "$DB_URL" ] || [ "${CHECK_SQL_PARSE_DRYRUN:-0}" = "1" ] || {
    echo "sql-parse gate: SCRATCH_DATABASE_URL is required (or set CHECK_SQL_PARSE_DRYRUN=1)" >&2
    exit 2
}

# Anchor to the repo that OWNS this script, not the invoking cwd —
# `git rev-parse` resolves the caller's repo and silently scans the wrong
# tree when run from a sibling checkout.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
DIRS=("$@")
[ ${#DIRS[@]} -eq 0 ] && DIRS=(crates)

# ── Extraction ──────────────────────────────────────────────────────────────
# One record per candidate, single physical line:
#   <file>:<line>\t<sql-with-\n-encoded-as-\x01>\n
# Two passes per file: raw strings (multi-line capable) then plain strings,
# skipping content inside raw spans (otherwise raw strings match twice).
# Strings containing { or } are format! templates → DYNAMIC, skipped.
perl -e '
    use strict; use warnings;
    my $sep = "\x1E";
    my %seen;
    foreach my $path (@ARGV) {
        open my $fh, "<", $path or next;
        my $src = do { local $/; <$fh> }; close $fh;
        my (@spans, @raw_ranges);
        while ($src =~ /\br(#*)"\n?(.*?)"\1/gs) {
            push @spans, [$-[0], $+[0], $2];
            push @raw_ranges, [$-[0], $+[0]];
        }
        # plain: "..." single-line, escape-aware, outside raw spans.
        # Captured content is RAW source text: Rust escapes (\n, \t, \",
        # \\) must be decoded before validation, else `…$2\nRETURNING…`
        # is sent to Postgres with literal backslash-n → bogus 42601.
        while ($src =~ /"((?:[^"\\\n]|\\.)*)"/g) {
            my ($s, $e) = ($-[0], $+[0]);
            next if grep { $s >= $_->[0] && $e <= $_->[1] } @raw_ranges;
            my $lit = $1;
            $lit =~ s/\\n/ /g;
            $lit =~ s/\\t/ /g;
            $lit =~ s/\\r/ /g;
            $lit =~ s/\\"/"/g;
            $lit =~ s/\\\\/\\/g;
            push @spans, [$s, $e, $lit];
        }
        foreach my $sp (sort { $a->[0] <=> $b->[0] } @spans) {
            my ($s, $sql) = ($sp->[0], $sp->[2]);
            next unless $sql =~ /\S/;
            next if $sql =~ /[{}]/;                       # format! template
            # QueryBuilder::new seeds are INCOMPLETE statements by design —
            # standalone parse would false-positive on every seed. \s* covers
            # the common style of a newline after the paren.
            my $pre = substr($src, ($s >= 40 ? $s - 40 : 0), ($s >= 40 ? 40 : $s));
            next if $pre =~ /QueryBuilder::new\s*\(\s*$/;
            next unless $sql =~ /^\s*(SELECT|INSERT|UPDATE|DELETE|WITH)\b/i;
            # Must contain a STRUCTURAL keyword beyond the leading verb, else
            # it is prose that happens to start with one — e.g. the failure
            # message in .expect("insert product") inside test files. Real
            # SQL always carries one; trivially-valid one-liners like
            # "SELECT 1" lose nothing by being skipped (nothing to catch).
            next unless $sql =~ /\b(FROM|INTO|VALUES|SET|WHERE|JOIN|GROUP\s+BY|ORDER\s+BY|RETURNING|HAVING|ON\s+CONFLICT|UNION)\b/i;
            # Newlines → \x01 so each record is ONE line (TSV consumers use
            # `read`, which would shred multi-line SQL). Sentinels are
            # translated back to spaces before psql sees the statement.
            $sql =~ s/\r?\n/\x01/g;
            $sql =~ s/\s+$//;
            my $line = 1 + (substr($src, 0, $s) =~ tr/\n//);
            my $key = "$path:$line\t$sql";
            next if $seen{$key}++;
            print "$key$sep\n";
        }
    }
' $(find "${DIRS[@]}" -type f -name '*.rs' | grep -v '/migrations/' || true) > /tmp/sqlgate.records

if [ "${CHECK_SQL_PARSE_DRYRUN:-0}" = "1" ]; then
    echo "sql-parse gate (dry run): candidates below"
    cat /tmp/sqlgate.records
    exit 0
fi

# Strip record separators into clean TSV: location<TAB>sql, and drop any
# record whose SQL is empty (keeps line counts aligned with the batch below).
RECORDS=$(mktemp)
sed 's/\x1E$//' /tmp/sqlgate.records | awk -F'\t' 'length($2) > 0' > "$RECORDS"
total=$(wc -l < "$RECORDS")
if [ "${total:-0}" -eq 0 ]; then
    echo "sql-parse gate: no static SQL candidates found in: ${DIRS[*]}"
    exit 0
fi

PSQL_BIN="${SQL_GATE_PSQL:-psql}"

# Connectivity preflight — an unreachable scratch DB must abort loudly,
# not masquerade as N SQL failures. DB_URL is intentionally unquoted: when
# SQL_GATE_PSQL is a docker-exec prefix, DB_URL carries multiple args
# ("-U postgres -d scratch"); URLs never contain spaces.
if ! $PSQL_BIN $DB_URL -X -q -c 'SELECT 1' >/dev/null 2>&1; then
    echo "sql-parse gate: FATAL — cannot reach SCRATCH_DATABASE_URL (is the scratch Postgres up? migrated?)" >&2
    exit 2
fi
echo "sql-parse gate: validating $total raw SQL strings against scratch schema"

# Schema-coverage bridge: tables created ONLY by runtime boot patches (static
# DDL in ecom-db/src/lib.rs AND sibling modules like ops-dispatch/src/schema.rs)
# don't exist in a migrations-only scratch. A 42P01 naming one of them is a
# documented coverage gap → WARN. Any other missing relation is a real bug
# (typo) → FAIL. CI's fresh-chain job applies the ecom-db patch, shrinking
# this set there.
BOOT_PATCH_TABLES=$(mktemp)
grep -rhoP 'CREATE TABLE IF NOT EXISTS\s+"?\w+' \
    $(find crates -type f -name '*.rs' -not -path '*/tests/*' 2>/dev/null) 2>/dev/null \
    | grep -oP '\w+$' | sort -u > "$BOOT_PATCH_TABLES" || true

# ── Batch validation (ONE psql session) ─────────────────────────────────────
BATCH=$(mktemp)
RESULTS=$(mktemp)
trap 'rm -f "$BATCH" "$RESULTS" "$RECORDS" "$BOOT_PATCH_TABLES" /tmp/sqlgate.records' EXIT

{
    echo "SET statement_timeout = '10s';"
    m=0
    while IFS=$'\t' read -r _loc sql; do
        # Marker sentinel is alnum-only BY DESIGN: a `case` pattern arm
        # beginning with `#` (e.g. ##MARK[0-9]*) is lexed as a COMMENT —
        # the arm silently vanishes and every error attributes to index 0.
        printf "SELECT '__SQLGATE_%d__';\n" "$(( m += 1 ))"
        # 1) trailing semicolons would terminate EXPLAIN's statement early
        # 2) $N placeholders → bare NULL (see HOW above). Known limit: a $
        #    inside a string literal is replaced too — lands as a visible
        #    FAIL for human review rather than silently passing.
        # 3) \x01 newline sentinels → REAL newlines, not spaces: `--` comments
        #     inside SQL must terminate at the newline. Collapsing to spaces
        #     makes a comment swallow the rest of the statement, which then
        #     merges with the next line (measured: bogus 42601 at the next
        #     statement's first token).
        # The trailing ';' is LOAD-BEARING: without a terminator, Postgres
        # parses `EXPLAIN <sql>` together with the NEXT line (the marker
        # SELECT) as one statement — errors then fire at the marker, masking
        # the real diagnosis (measured: 42702 surfaced as 42601-at-marker).
        # It sits on its OWN line so a trailing `--` comment in the SQL can't
        # swallow it (a lone ';' is a legal empty statement in psql).
        printf 'EXPLAIN %s\n;\n' \
            "$(printf '%s' "$sql" | sed -e 's/;[[:space:]]*$//' -e 's/\$[0-9][0-9]*/NULL/g' | tr '\001' '\n')"
    done < "$RECORDS"
} > "$BATCH"

$PSQL_BIN $DB_URL -X -q -A -t -v ON_ERROR_STOP=0 -v VERBOSITY=verbose \
    < "$BATCH" > "$RESULTS" 2>&1

# psql-level failure (bad connection etc.) — nothing was validated:
if ! grep -q '__SQLGATE_1__' "$RESULTS"; then
    echo "sql-parse gate: FATAL — psql produced no results; connection or schema failure:" >&2
    head -5 "$RESULTS" >&2
    exit 2
fi

# ── Attribute errors to their statements ────────────────────────────────────
# VERBOSITY=verbose error lines carry the SQLSTATE: "…ERROR:  42702: message".
# Where no code is parseable we record the PARSE sentinel → FAIL (never a
# silent pass).
declare -A RC RMSG
cur=0
while IFS= read -r line; do
    case "$line" in
        __SQLGATE_[0-9]*__) cur=${line##*__SQLGATE_}; cur=${cur%%__} ;;
        *ERROR:*)
            RC[$cur]="$(printf '%s' "$line" | sed -n 's/.*ERROR:[[:space:]]*\([0-9A-Z]\{5\}\):.*/\1/p')"
            RC[$cur]=${RC[$cur]:-PARSE}
            RMSG[$cur]="$(printf '%s' "$line" | head -c 220)"
            ;;
    esac
done < "$RESULTS"

# ── Classify ────────────────────────────────────────────────────────────────
fail=0; warn=0; pass=0; n=0
while IFS=$'\t' read -r loc sql; do
    n=$(( n + 1 ))
    if [ -z "${RC[$n]:-}" ]; then
        pass=$(( pass + 1 ))
        continue
    fi
    code="${RC[$n]}"
    case "$code" in
        # 42725 (operator not unique) joins the WARN set: the $N→NULL
        # substitution strips bind types, so e.g. SQL `-$2` becomes `-NULL`
        # — unary minus on untyped NULL is genuinely indeterminable out of
        # band, and the real statement is fine once sqlx binds a typed value.
        42P18|42P02|42704|42883|42725)
            warn=$(( warn + 1 ))
            printf 'WARN  [%s] %s\n      (not verifiable out of band — verify in integration tests)\n      %s\n' \
                "$code" "$loc" "$(printf '%s' "${RMSG[$n]}" | head -c 160)"
            ;;
        42P01)
            rel="$(printf '%s' "${RMSG[$n]}" | sed -n 's/.*relation "\([^"]*\)" does not exist.*/\1/p')"
            rel=${rel#public.}
            if [ -n "$rel" ] && grep -qx "$rel" "$BOOT_PATCH_TABLES"; then
                warn=$(( warn + 1 ))
                printf 'WARN  [42P01-boot-patch-table] %s\n      "%s" is created by the boot patch, absent from migrations-only scratch — verify via fresh-chain CI\n' "$loc" "$rel"
            else
                fail=$(( fail + 1 ))
                printf 'FAIL  [%s] %s\n      %s\n      SQL: %s\n' "$code" "$loc" \
                    "$(printf '%s' "${RMSG[$n]}" | head -c 160)" \
                    "$(printf '%s' "$sql" | tr '\001' ' ' | head -c 120)"
            fi
            ;;
        *)
            fail=$(( fail + 1 ))
            printf 'FAIL  [%s] %s\n      %s\n      SQL: %s\n' "$code" "$loc" \
                "$(printf '%s' "${RMSG[$n]}" | head -c 160)" \
                "$(printf '%s' "$sql" | tr '\001' ' ' | head -c 120)"
            ;;
    esac
done < "$RECORDS"

echo "sql-parse gate: $pass OK, $warn unverifiable, $fail FAILED (of $total)"

if [ "$fail" -gt 0 ]; then
    echo "sql-parse gate: FAILED — Postgres rejects $fail raw SQL string(s)."
    exit 1
fi
echo "sql-parse gate: OK"
