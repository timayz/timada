#!/usr/bin/env bash
# Load-tests the three-node cluster through the storefront, on a
# platform made afresh under data/load: builds everything (release unless
# LOAD_PROFILE says otherwise), migrates the three nodes, starts two of them,
# seeds the shop through the third (so the seed's writes reach a quorum),
# starts it, starts the storefront through Traefik's balancer over the
# nodes' store API, waits for the catalogue to show, then runs
# timada-loadtest with the arguments given (`ramp` or `soak` and their
# flags; `timada-loadtest --help`). Expects the compose stack (`make up`:
# Traefik, MailDev, stripe-mock) and the snapshot in seeds/chatounette
# (`make snapshot.chatounette`). Run inside `nix develop`.
#
#   scripts/loadtest.sh ramp --start 2 --factor 1.5 --step-secs 60
#   scripts/loadtest.sh soak --rate 5 --secs 1800
#
# Every run leaves carts, orders and invoices behind, so the next one would
# start from a bigger platform. LOAD_SNAPSHOT=1 keeps the platform as it is
# once seeded and the storefront's catalogue is in (data/load-snapshot, one
# `timada-dashboard snapshot` per node: the servers are stopped for it, then
# started again), and LOAD_REUSE=1 starts from that copy instead of seeding,
# so runs compare.
# Without a copy, LOAD_REUSE=1 starts again over what the last run left.
#
# LOAD_BIN names a directory of binaries built elsewhere (another checkout's
# target/<profile>): nothing is built here then. scripts/loadtest-compare.sh
# uses it to run two branches in turn, each built once.
#
# The nodes' and the storefront's logs, and the report, stay in data/load.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ $# -eq 0 ]; then
  set -- ramp
fi

profile="${LOAD_PROFILE:-release}"
case "$profile" in
  dev) bin=target/debug ;;
  *) bin="target/$profile" ;;
esac
dashboard="${LOAD_DASHBOARD:-https://timada.localhost}"
target="${LOAD_TARGET:-https://storefront.localhost}"
stripe_mock="${LOAD_STRIPE_MOCK:-http://localhost:12111}"

if ! curl -s -o /dev/null "$stripe_mock/v1/balance"; then
  echo "stripe-mock is not reachable at $stripe_mock: run 'make up' first" >&2
  exit 1
fi
if [ ! -f seeds/chatounette/catalog.json.gz ]; then
  echo "no snapshot in seeds/chatounette: run 'make snapshot.chatounette' first" >&2
  exit 1
fi

if [ -n "${LOAD_BIN:-}" ]; then
  bin="$LOAD_BIN"
  for built in timada-dashboard storefront timada-loadtest; do
    if [ ! -x "$bin/$built" ]; then
      echo "no $built in $bin (LOAD_BIN)" >&2
      exit 1
    fi
  done
else
  topcoat asset bundle -p timada-dashboard --profile "$profile"
  cargo build --profile "$profile" -p timada-dashboard -p storefront -p timada-loadtest
fi
# The nodes' certificate (config/load-node*.toml).
scripts/cluster-cert.sh

node() {
  "$bin/timada-dashboard" --config "config/load-node$1.toml" "${@:2}"
}

# One `timada-dashboard snapshot` per node; node 0's also holds the
# storefront's database and the seed's settings.
kept=data/load-snapshot
storefront_files=(--also data/load/storefront.db --also data/load/seed.env)

reuse=""
if [ "${LOAD_REUSE:-}" = 1 ] && [ -s "$kept/node0/also/seed.env" ]; then
  reuse=1
  rm -rf data/load
  mkdir -p data/load
  # Every node from copies taken together, all stopped (the ports are
  # checked below, before anything starts).
  for i in 0 1 2; do
    extra=()
    [ "$i" = 0 ] && extra=("${storefront_files[@]}")
    node "$i" snapshot restore "$kept/node$i" --all-nodes "${extra[@]}" >/dev/null
  done
  echo "starting from the copy in $kept" >&2
elif [ "${LOAD_REUSE:-}" = 1 ] && [ -s data/load/seed.env ]; then
  reuse=1
  rm -f data/load/report.json
else
  rm -rf data/load
  mkdir -p data/load
fi
pids=()
# Stops every server this script started, and waits until they are gone.
stop_platform() {
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  for pid in "${pids[@]}"; do wait "$pid" 2>/dev/null || true; done
  pids=()
}
trap stop_platform EXIT

# Waits for $1 to answer, for up to $2 seconds.
wait_for() {
  if ! curl -sk --retry "$2" --retry-delay 1 --retry-all-errors -o /dev/null "$1"; then
    echo "$1 did not answer: see data/load/*.log" >&2
    exit 1
  fi
}

# Starts node $1 in the background. The binary itself, not through `node`:
# a function sent to the background is a subshell, and killing it would
# leave the server running.
serve() {
  "$bin/timada-dashboard" --config "config/load-node$1.toml" serve >>"data/load/node$1.log" 2>&1 &
  pids+=($!)
  node_pid[$1]=$!
}
declare -A node_pid

# A server left from an earlier run would take the ports and answer instead.
for port in 3000 3001 3002 3457 4321 4322 4323 7000 7001 7002 7100 7101 7102 9100 9101 9102 12112; do
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "port $port is in use: stop what listens there first" >&2
    exit 1
  fi
done

# The storefront gives up when the store is not answering yet (nodes just
# started, waiting for one another): it is started again until it stays up.
start_storefront() {
  STORE_DB=data/load/storefront.db \
    STORE_ADDR=store.timada.localhost:4320 \
    STORE_TLS_CA="${STORE_TLS_CA:-/etc/ssl/certs/ca-certificates.crt}" \
    HOST=0.0.0.0 PORT=3457 TRUSTED_PROXIES=172.16.0.0/12 \
    STORE_COOKIE_KEY=load-only-cookie-key-load-only-cookie-key \
    "$bin/storefront" >>data/load/storefront.log 2>&1 &
  storefront=$!
}

# The storefront's own count of its copy, from its status endpoint: its file
# is the one process's while it runs.
products() {
  curl -s http://127.0.0.1:3457/store/status 2>/dev/null \
    | sed -nE 's/.*"products":([0-9]+).*/\1/p' | grep . || echo 0
}

# Starts the three nodes (migrating and seeding a fresh platform), then the
# storefront, and returns once its copy of the catalogue stops growing.
start_platform() {
  # A copy saved by an older build is brought to this one's schema as well:
  # `serve` refuses a store with migrations left to apply.
  for i in 0 1 2; do node "$i" migrate >/dev/null; done
  serve 1
  serve 2
  wait_for http://127.0.0.1:3001/auth/login 60
  wait_for http://127.0.0.1:3002/auth/login 60

  if [ -z "$reuse" ]; then
    # The seed logs on stdout too: only its STORE_* lines are settings.
    if ! node 0 seed --snapshot seeds/chatounette --tenant Chatounette \
      --owner load@example.org --owner-password load-test-password \
      --storefront-url "$target" --pages storefront/pages \
      --test-payments --env-file data/load/seed.env >data/load/seed.out 2>&1; then
      echo "the seed failed: see data/load/seed.out" >&2
      exit 1
    fi
  fi
  set -a
  # shellcheck disable=SC1091
  . data/load/seed.env
  set +a

  serve 0
  wait_for http://127.0.0.1:3000/auth/login 60
  wait_for "$dashboard/auth/login" 30

  STORE_DB=data/load/storefront.db "$bin/storefront" migrate >/dev/null
  for _ in $(seq 30); do
    start_storefront
    sleep 3
    if kill -0 "$storefront" 2>/dev/null; then break; fi
  done
  if ! kill -0 "$storefront" 2>/dev/null; then
    echo "the storefront does not start: see data/load/storefront.log" >&2
    exit 1
  fi
  pids+=("$storefront")

  # The storefront's copy of the catalogue fills from the store, a while for
  # a whole snapshot: the run starts once it stops growing.
  last=-1
  still=0
  for _ in $(seq 720); do
    count=$(products)
    if [ "$count" -gt 0 ] && [ "$count" = "$last" ]; then
      still=$((still + 1))
      if [ "$still" -ge 4 ]; then break; fi
    else
      still=0
      echo "storefront: $count products" >&2
    fi
    last=$count
    sleep 5
  done
  if [ "$still" -lt 4 ]; then
    echo "the storefront's catalogue is still filling after an hour: see data/load/storefront.log" >&2
    exit 1
  fi
}

start_platform

if [ "${LOAD_SNAPSHOT:-}" = 1 ]; then
  # The files are copied with the servers stopped, so every database is
  # whole and the three nodes' copies agree; then the run starts over them.
  stop_platform
  for i in 0 1 2; do
    extra=()
    [ "$i" = 0 ] && extra=("${storefront_files[@]}")
    node "$i" snapshot save "$kept/node$i" --replace "${extra[@]}" >/dev/null
  done
  echo "platform kept in $kept" >&2
  reuse=1
  start_platform
fi

watch=(
  --watch "node0=${node_pid[0]}" --watch "node1=${node_pid[1]}" --watch "node2=${node_pid[2]}"
  --watch "storefront=$storefront"
)
# Traefik ends the TLS of every request: watched too, from its container's
# process on this host.
traefik=$(docker inspect -f '{{.State.Pid}}' "$(docker ps -qf name=traefik | head -1)" 2>/dev/null || true)
if [ -n "$traefik" ] && [ "$traefik" != 0 ]; then
  watch+=(--watch "traefik=$traefik")
fi
for i in 0 1 2; do
  for suffix in "" -wal -log; do
    watch+=(--watch-file "data/load/node$i/timada.db$suffix")
  done
done

"$bin/timada-loadtest" "$@" --target "$target" --dashboard "$dashboard" \
  --stripe-mock "$stripe_mock" --report data/load/report.json "${watch[@]}"
