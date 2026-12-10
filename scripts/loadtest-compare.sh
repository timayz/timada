#!/usr/bin/env bash
# Runs the load rig on two branches in turn, to compare them: each is built
# once, in a checkout of its own under data/load-builds (kept, so the next
# comparison only builds what changed), and every run starts from the same
# seeded copy (scripts/loadtest.sh, LOAD_SNAPSHOT and LOAD_REUSE). Switching
# branches in one checkout instead builds the dashboard again before every
# run.
#
#   scripts/loadtest-compare.sh main my-branch -- soak --rate 10 --secs 420
#   scripts/loadtest-compare.sh --runs 3 main my-branch -- soak --rate 10 --secs 420
#
# Each pair of runs goes first ref, then second; two pairs unless --runs says
# otherwise. The builds are release ones unless LOAD_PROFILE says otherwise.
# LOAD_REUSE=1 starts from the copy already in data/load-snapshot instead of
# seeding. LOAD_REST is the pause between two runs, in seconds (60).
#
# The reports and each run's output stay in data/load-compare, and the last
# lines give every run's summary. Same needs as scripts/loadtest.sh.
set -euo pipefail
cd "$(dirname "$0")/.."

runs=2
if [ "${1:-}" = --runs ]; then
  runs=$2
  shift 2
fi
if [ $# -lt 2 ] || [ "$1" = -- ] || [ "$2" = -- ]; then
  echo "usage: $0 [--runs N] <ref> <ref> [-- <timada-loadtest arguments>]" >&2
  exit 1
fi
refs=("$1" "$2")
shift 2
if [ "${1:-}" = -- ]; then shift; fi

profile="${LOAD_PROFILE:-release}"
case "$profile" in
  dev) built=target/debug ;;
  *) built="target/$profile" ;;
esac
rest="${LOAD_REST:-60}"

# A ref's name as a directory's.
slug() {
  printf '%s' "$1" | tr -c 'A-Za-z0-9._' '-'
}
if [ "$(slug "${refs[0]}")" = "$(slug "${refs[1]}")" ]; then
  echo "the two refs are the same" >&2
  exit 1
fi

for ref in "${refs[@]}"; do
  commit=$(git rev-parse --verify --quiet "$ref^{commit}") || {
    echo "no such ref: $ref" >&2
    exit 1
  }
  tree="data/load-builds/$(slug "$ref")"
  if [ -e "$tree/.git" ]; then
    git -C "$tree" checkout --quiet --detach "$commit"
  else
    mkdir -p data/load-builds
    git worktree add --quiet --detach "$tree" "$commit"
  fi
  echo "building $ref ($(git -C "$tree" rev-parse --short HEAD), $profile)" >&2
  (
    cd "$tree"
    topcoat asset bundle -p timada-dashboard --profile "$profile"
    cargo build --profile "$profile" -p timada-dashboard -p storefront -p timada-loadtest
  )
done

out=data/load-compare
rm -rf "$out"
mkdir -p "$out"
seeded="${LOAD_REUSE:-}"
first=1
for n in $(seq "$runs"); do
  for ref in "${refs[@]}"; do
    name="$(slug "$ref")-$n"
    if [ -z "$first" ]; then sleep "$rest"; fi
    first=""
    echo "run $name" >&2
    status=0
    if [ -z "$seeded" ]; then
      LOAD_SNAPSHOT=1 LOAD_REUSE="" LOAD_BIN="$PWD/data/load-builds/$(slug "$ref")/$built" \
        scripts/loadtest.sh "$@" >"$out/$name.log" 2>&1 || status=$?
      seeded=1
    else
      LOAD_SNAPSHOT="" LOAD_REUSE=1 LOAD_BIN="$PWD/data/load-builds/$(slug "$ref")/$built" \
        scripts/loadtest.sh "$@" >"$out/$name.log" 2>&1 || status=$?
    fi
    # timada-loadtest ends with 2 when a step broke a limit or something odd
    # was seen: the run still counts. Without a report there is no run.
    if [ ! -s data/load/report.json ]; then
      echo "run $name gave no report (status $status): see $out/$name.log" >&2
      exit 1
    fi
    cp data/load/report.json "$out/$name.json"
  done
done

echo
for n in $(seq "$runs"); do
  for ref in "${refs[@]}"; do
    name="$(slug "$ref")-$n"
    printf '%s\n  %s\n' "$name" "$(grep -a ' requests, ' "$out/$name.log" | tail -1)"
  done
done
echo "reports and output: $out"
