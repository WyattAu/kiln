#!/usr/bin/env bash
# Guard against the "QueryBuilder double-VALUES" incident class (2026-09-06).
#
# sqlx's QueryBuilder::push_values() emits the `VALUES ` keyword itself. Seeding
# the builder with a trailing "VALUES " produces `VALUES VALUES` at runtime —
# invisible to the compiler, fatal to Postgres, and historically silent:
#   - binary/src/analytics.rs  run_rfm_scoring     (born broken 2026-08-26)
#   - binary/src/analytics.rs  run_ltv_prediction  (born broken 2026-08-26)
#   - ecom-worker/quant_desk.rs (regression-by-refactor 2026-09-01, error discarded)
# Three instances across two repos in six days; zero were caught by clippy,
# unit tests, or e2e. This gate catches the pattern at lint time.
#
# Rule: flag any QueryBuilder::new(<string literal>) whose literal ends with
# the VALUES keyword when the same builder is subsequently fed through
# push_values (within a 400-char lookahead of the chained call).
#
# False positives: current trees are clean, so there is no grandfathering
# allowlist to maintain (unlike lint-money-paths.sh). If a real false positive
# appears, restructure the SQL seed; do not weaken this gate.
#
# Usage: check-querybuilder-seeds.sh [dirs...]   (default: crates)
set -euo pipefail

# Default scan roots are engine crates when run inside ecom-engine

DIRS=("$@")
[ ${#DIRS[@]} -eq 0 ] && DIRS=(binary/src crates)

files=()
for d in "${DIRS[@]}"; do
    [ -d "$d" ] || continue
    while IFS= read -r -d '' f; do
        files+=("$f")
    done < <(find "$d" -type f -name '*.rs' -print0)
done

if [ ${#files[@]} -eq 0 ]; then
    echo "QueryBuilder SQL seed lint: no Rust files under: ${DIRS[*]} — skipping"
    exit 0
fi

export LC_ALL=C

if perl -e '
    use strict; use warnings;
    my $fail = 0;
    FILE: foreach my $path (@ARGV) {
        open my $fh, "<", $path or next FILE;
        my $src = do { local $/; <$fh> };
        close $fh;
        # Match QueryBuilder::new( <raw or plain string literal> ).
        # Raw:  r#*"..."#*   (backreference keeps hash count honest)
        # Plain: "..."       (escape-aware, single line)
        while ($src =~ /\bQueryBuilder::new\s*\(\s*(r(#*)"(.*?)"\2|"(?:[^"\\]|\\.)*")\s*\)/gs) {
            my ($token, $hashes, $raw_lit) = ($1, $2, $3);
            my $lit;
            if (defined $hashes) {
                $lit = $raw_lit;
            } else {
                ($lit = $token) =~ s/^"//;
                $lit =~ s/"$//;
                $lit =~ s/\\n/\n/g;
                $lit =~ s/\\"/"/g;
                $lit =~ s/\\\\/\\/g;
            }
            next unless $lit =~ /\bVALUES\s*$/i;
            my $tail = substr($src, pos($src), 400);
            next unless $tail =~ /\bpush_values\b/;
            my $mstart = pos($src) - length($&);
            my $line = 1 + (substr($src, 0, $mstart) =~ tr/\n//);
            print "VIOLATION: $path:$line\n";
            print "  QueryBuilder seeded with a trailing VALUES keyword, then fed through push_values.\n";
            print "  sqlx push_values() emits VALUES itself — this SQL contains VALUES VALUES at runtime.\n";
            print "  Fix: drop the trailing VALUES from the QueryBuilder::new seed string.\n";
            $fail = 1;
        }
    }
    exit($fail ? 1 : 0);
' "${files[@]}"; then
    echo "QueryBuilder SQL seed lint: OK (${#files[@]} files scanned, 0 violations)"
    exit 0
else
    echo "QueryBuilder SQL seed lint: FAILED"
    exit 1
fi
