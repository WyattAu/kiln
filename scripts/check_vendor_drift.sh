#!/usr/bin/env bash
# Compares vendored kit versions in crates/vendor/ against crates.io.
# Exit 1 if any vendor copy is older than the published crate.
set -euo pipefail
DRIFT=0
for vendored in crates/vendor/*/Cargo.toml; do
  name=$(grep -m1 '^name = ' "$vendored" | sed 's/.*"\(.*\)".*/\1/')
  vendored_ver=$(grep -m1 '^version = ' "$vendored" | sed 's/.*"\(.*\)".*/\1/')
  # published name may differ from dir name (money -> decimal-money, retry-backoff -> loop-retry)
  crate_name="$name"
  [ "$name" = "money" ] && crate_name="decimal-money"
  [ "$name" = "loop-retry" ] && crate_name="loop-retry"
  published=$(cargo search "$crate_name" --limit 1 2>/dev/null | grep -m1 "^$crate_name = " | sed 's/.*= "\([^"]*\)".*/\1/')
  if [ -z "$published" ]; then echo "WARN: $crate_name not found on crates.io"; continue; fi
  if [ "$vendored_ver" != "$published" ]; then
    echo "DRIFT: $name vendored=$vendored_ver published=$published"
    DRIFT=1
  else
    echo "OK: $name $vendored_ver"
  fi
done
exit $DRIFT
