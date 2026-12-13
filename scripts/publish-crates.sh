#!/usr/bin/env bash
# Publishes `timada-storefront` and the crates of this workspace it depends
# on to crates.io, at the version this checkout holds: what a shop outside
# the workspace builds on (#865). Needs CARGO_REGISTRY_TOKEN.
#
# A release sends them through the organisation's shared workflow (the
# `cargo` job of `.github/workflows/publish.yaml`), which takes the crates
# marked `publish = true`. This script is its rehearsal (--dry-run, which
# the release runs first), and what is run by hand where that workflow
# stops: the first release, and one that was left half-sent.
#
#   scripts/publish-crates.sh [--dry-run]
#
# A crate whose version is on crates.io already is left alone, so a run that
# stopped half-way is simply run again. cargo sorts the others by what
# depends on what, builds each one alone from its packaged files, and waits
# for one to be listed before sending the next.
#
# crates.io takes five crates it has never seen in a row, then one every ten
# minutes: the first release, with all of them new, is told to come back.
# The script then waits and goes on with what is left.
#
# --dry-run packages and builds each crate without sending any.
set -euo pipefail
cd "$(dirname "$0")/.."

dry_run=0
if [ "${1:-}" = "--dry-run" ]; then
  dry_run=1
fi

# The crates left to send, as `-p name` arguments.
missing() {
  local name version
  while read -r name version; do
    if curl -fsS "https://index.crates.io/${name:0:2}/${name:2:2}/$name" 2>/dev/null \
      | grep -qF "\"vers\":\"$version\""; then
      echo "$name $version is on crates.io" >&2
    else
      printf -- '-p\n%s\n' "$name"
    fi
  done < <(
    cargo tree -p timada-storefront -e normal,build,dev --prefix none -f '{p}' \
      | sed -nE 's/^(timada-[a-z-]+) v([^ ]+) \(.*/\1 \2/p' | sort -u
  )
}

if [ "$dry_run" = 1 ]; then
  mapfile -t crates < <(missing)
  if [ "${#crates[@]}" -gt 0 ]; then
    cargo publish --dry-run "${crates[@]}"
  fi
  exit 0
fi

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
# Eleven crates, five at once then one every ten minutes: a dozen rounds
# is more than the first release needs.
for _ in $(seq 12); do
  mapfile -t crates < <(missing)
  if [ "${#crates[@]}" = 0 ]; then
    exit 0
  fi
  if cargo publish "${crates[@]}" 2>&1 | tee "$log"; then
    exit 0
  fi
  if ! grep -qiE '429|too many' "$log"; then
    exit 1
  fi
  echo "crates.io asks to wait: going on in ten minutes" >&2
  sleep 630
done
echo "crates.io still refuses after two hours" >&2
exit 1
