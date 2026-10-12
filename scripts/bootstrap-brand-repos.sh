#!/usr/bin/env bash
# Bootstrap the three new brand orgs + repos on Forgejo, scaffolded from `starter`.
#
# Docs: docs/TRADE_SERVICE_VERTICAL.md ("Repo + organization bootstrap")
#
# Requires: FORGEJO_TOKEN with `write:organization` + `write:repository`.
# Verified absent in the dev environment that authored this script
# (unauthenticated POST /api/v1/orgs → 401; no credential helper) — run
# this interactively once a token exists.
#
# Usage:
#   FORGEJO_TOKEN=... ./scripts/bootstrap-brand-repos.sh            # all four
#   FORGEJO_TOKEN=... ./scripts/bootstrap-brand-repos.sh carpentry  # one
#
# Org/repo names are placeholders — rename freely in the Forgejo UI
# afterwards; only the remote URL changes.

set -euo pipefail

FORGEJO_HOST="forgejo.wyattau.com"
# Clone over HTTPS with the token (SSH :2222 may be LAN-only), then
# point the remote at the credential-free SSH URL like the other repos.
STARTER_HTTPS="https://forgejo.wyattau.com/Kiln/starter.git"
STARTER_REMOTE="ssh://git@git.wyattau.com:2222/Kiln/starter.git"
PARENT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# brand|repo|default_branch_description
BRANDS=(
  "carpentry|carpentry_mono|Trade-services brand (ops-service vertical)"
  "seller|seller_mono|Single-seller goods shop"
  "restaurant|restaurant_mono|Food-ops brand (food_ops=true)"
  "tutoring|tutoring_mono|Tutoring brand (ops-service scheduling vertical)"
)

die() { echo "error: $*" >&2; exit 1; }

[[ -n "${FORGEJO_TOKEN:-}" ]] || die "FORGEJO_TOKEN not set — mint one with write:organization + write:repository"
command -v curl >/dev/null || die "curl required"
command -v jq >/dev/null || die "jq required"

api() { # method path [json]
  local method="$1" path="$2" body="${3:-}"
  if [[ -n "$body" ]]; then
    curl -sS -f -X "$method" \
      -H "Authorization: token $FORGEJO_TOKEN" \
      -H "Content-Type: application/json" \
      -d "$body" "https://$FORGEJO_HOST/api/v1$path"
  else
    curl -sS -f -X "$method" \
      -H "Authorization: token $FORGEJO_TOKEN" \
      "https://$FORGEJO_HOST/api/v1$path"
  fi
}

ensure_org() {
  local org="$1"
  if api GET "/orgs/$org" >/dev/null 2>&1; then
    echo "✓ org exists: $org"
  else
    api POST /orgs "{\"username\":\"$org\",\"full_name\":\"$org\",\"visibility\":\"private\"}" >/dev/null \
      && echo "✓ org created: $org" \
      || die "could not create org $org (check token scopes)"
  fi
}

ensure_repo() {
  local org="$1" repo="$2" desc="$3"
  if api GET "/repos/$org/$repo" >/dev/null 2>&1; then
    echo "✓ repo exists: $org/$repo"
  else
    api POST "/orgs/$org/repos" "{\"name\":\"$repo\",\"description\":\"$desc\",\"private\":true,\"auto_init\":false}" >/dev/null \
      && echo "✓ repo created: $org/$repo" \
      || die "could not create repo $org/$repo"
  fi
}

scaffold() {
  local org="$1" repo="$2"
  local dest="$PARENT_DIR/$repo"
  if [[ -d "$dest/.git" ]]; then
    echo "✓ already scaffolded: $dest"
    return
  fi
  git clone "https://wyatt:${FORGEJO_TOKEN}@forgejo.wyattau.com/Kiln/starter.git" "$dest"
  git -C "$dest" remote set-url origin "ssh://git@git.wyattau.com:2222/$org/$repo.git"
  git -C "$dest" remote set-url --push origin "ssh://git@git.wyattau.com:2222/$org/$repo.git"
  git -C "$dest" remote add forgejo-https "https://forgejo.wyattau.com/$org/$repo.git"

  # Rename the crate + brand identity. brand.toml is the SSOT; the crate
  # name appears in binary/Cargo.toml and src/main.rs log lines.
  sed -i "s/^name = \"store-server\"/name = \"$org-server\"/" "$dest/binary/Cargo.toml" 2>/dev/null || true
  sed -i "s/store-server/$org-server/g" "$dest/binary/src/main.rs" 2>/dev/null || true
  sed -i "s/name = \"Your Store\"/name = \"$org\"/" "$dest/brand.toml"
  sed -i "s/domain = \"localhost\"/domain = \"$org.example.com\"/" "$dest/brand.toml"

  # Per-brand feature defaults (edit freely post-bootstrap):
  case "$org" in
    restaurant)
      sed -i 's/^food_ops = .*/food_ops = true/; s/^food_takeaway = .*/food_takeaway = true/' "$dest/brand.toml" ;;
    carpentry|tutoring)
      # Trade-services brand: service_ops on, food gates off,
      # research-consent off. The binary's ecom-http dep also needs
      # features = ["service"] added (engine-side, not brand.toml).
      sed -i 's/^food_ops = .*/food_ops = false/; s/^food_takeaway = .*/food_takeaway = false/' "$dest/brand.toml"
      sed -i '/^\[features\]/a service_ops = true         # trade-services vertical (engine `service` feature)' "$dest/brand.toml"
      # The engine defaults research_use_consent ON (fail closed) — see
      # docs/TRADE_SERVICE_VERTICAL.md §0. Ordinary commerce opts out:
      sed -i '/^\[features\]/a research_use_consent = false   # not a research-chemicals brand' "$dest/brand.toml" ;;
    seller)
      # Non-food goods shop: food gates OFF, research-consent OFF.
      sed -i 's/^food_ops = .*/food_ops = false/; s/^food_takeaway = .*/food_takeaway = false/' "$dest/brand.toml"
      # The engine defaults research_use_consent ON (fail closed) — see
      # docs/TRADE_SERVICE_VERTICAL.md §0. Ordinary commerce opts out:
      sed -i '/^\[features\]/a research_use_consent = false   # not a research-chemicals brand' "$dest/brand.toml" ;;
  esac

  echo "✓ scaffolded: $dest (remote → $org/$repo)"
  echo "  next: cd $dest && edit brand.toml && git push -u origin main"
}

SELECTED="${1:-all}"
for entry in "${BRANDS[@]}"; do
  IFS='|' read -r org repo desc <<<"$entry"
  [[ "$SELECTED" == "all" || "$SELECTED" == "$org" ]] || continue
  ensure_org "$org"
  ensure_repo "$org" "$repo" "$desc"
  scaffold "$org" "$repo"
done

echo
echo "Done. Reminder: the consent-gate fix must land before the seller or"
echo "carpentry brands take real orders (docs/TRADE_SERVICE_VERTICAL.md)."
