#!/usr/bin/env bash
# Oracle integration tests. Starts Oracle and MongoDB in a separate Compose
# project, resets the test schema, and runs the named test target in the bank
# dev image on the project's data network.
# Usage: scripts/dev/it-oracle.sh <target>|all [--fresh]
#   targets: tune-seed, tune-capture, driver-bench, driver-parity, db-pool, mongo-users, migrations, backfill, listeners, auth, accounts, transfers, payees, inbound, password_reset, deposits, loans, outbox, outbox-outage, observability, e2e, browser-dates, generator-bc, generator-cards, generator-behavior, generator-scenarios, generator-lifecycle
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
. "$root/scripts/dev/cargo-container.sh"
project="${SALTATION_IT_PROJECT:-saltation-it}"
case "$project" in
  *[!a-z0-9_-]*) echo "invalid isolated integration project: $project" >&2; exit 2 ;;
  saltation-it|saltation-it-[a-z0-9]*) ;;
  *) echo "invalid isolated integration project: $project" >&2; exit 2 ;;
esac
cargo_name="${project}-cargo"
target="${1:-all}"
candidate_image="${SALTATION_IT_GENERATOR_IMAGE:-}"
candidate_bank_image="${SALTATION_IT_BANK_IMAGE:-}"
maintenance_minutes="${SALTATION_MAINTENANCE_MINUTES:-0}"
if [[ -n "$candidate_image" ]]; then
  case "$target" in
    generator-bc|generator-cards|generator-behavior|generator-scenarios|generator-lifecycle) ;;
    *) echo "generator candidate mode requires an explicit generator proof target" >&2; exit 2 ;;
  esac
  if [[ "$project" == saltation-it ]]; then
    echo "generator candidate mode requires a dedicated SALTATION_IT_PROJECT" >&2
    exit 2
  fi
  if [[ "$(docker image inspect -f '{{.Os}}/{{.Architecture}} {{.Config.User}}' "$candidate_image")" != "linux/arm64 10001:10001" ]]; then
    echo "generator candidate image must be available locally for Linux ARM64 and run as 10001:10001" >&2
    exit 2
  fi
  if [[ -n "$candidate_bank_image" ]] &&
    [[ ! "$candidate_bank_image" =~ ^[^@[:space:]]+@sha256:[a-f0-9]{64}$ ||
      "$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$candidate_bank_image")" != "linux/arm64" ]]; then
    echo "the candidate Bank image must be digest-pinned and available locally for Linux ARM64" >&2
    exit 2
  fi
fi
restored_outbox_mode="${TUNE_RESTORED_OUTBOX_STATS-0}"
case "$restored_outbox_mode" in
  0) ;;
  control|1)
    if [[ "$project" == saltation-it || "$target" != driver-bench || $# != 1 ||
          "${BENCH_POPULATED:-}" != 1 || "${BENCH_ONLY:-}" != outbox:1 ||
          "${BENCH_ORA_SNAP:-}" != 1 || "${BENCH_CAPTURE:-}" == 1 || "${BENCH_RUNS:-1}" != 1 ||
          "${BENCH_RATE+x}" == x || "${BENCH_RESULT_NAME:-bench.jsonl}" != bench.jsonl ]]; then
      echo 'restored outbox: use driver-bench with a dedicated project, populated outbox:1 and Oracle snapshots' >&2
      exit 2
    fi
    BENCH_RUNS=1
    ;;
  *) echo 'restored outbox: expected TUNE_RESTORED_OUTBOX_STATS=0, control or 1' >&2; exit 2 ;;
esac
# shellcheck source=scripts/dev/oracle-tune/tooling.sh
. "$root/scripts/dev/oracle-tune/tooling.sh"

# State lives outside the checkout (CI checkouts delete untracked files), so the
# test database is created once and reused across runs (plan oracle-ci-speed).
project_state="$HOME/.cache/$project"
state_dir="${SALTATION_IT_DIR:-$project_state}"
mkdir -p "$project_state" "$state_dir" && chmod 700 "$project_state" "$state_dir"
env_file="$state_dir/env"
compose=(docker compose -p "$project" -f "$root/infra/compose/compose.yml" --env-file "$env_file" --profile ci)
if [[ "$target" == classic-e2e ]]; then
  [[ "$project" == saltation-it-classic-* ]] || { echo 'classic-e2e requires a dedicated saltation-it-classic-* project' >&2; exit 2; }
  for volume in kafka_data namenode_data datanode_data; do
    if docker volume inspect "${project}_$volume" >/dev/null 2>&1; then
      echo 'classic-e2e requires a project with empty Kafka and HDFS volumes' >&2
      exit 2
    fi
  done
  compose+=(-f "$root/infra/compose/classic.yml" -f "$root/infra/compose/classic-bank.yml" -f "$root/infra/compose/classic-test.yml" --profile bronze)
  if [[ "${SALTATION_CLASSIC_LIMITS:-0}" == 1 ]]; then
    compose+=(-f "$root/infra/compose/classic-limits.yml")
  fi
  mkdir -p "$root/.evidence/benchmarks/oci-classic-rollout"
  . "$root/scripts/dev/classic-proof.sh"
fi
if [[ -n "$candidate_image" ]]; then
  compose+=(-f "$root/generator/compose.rust.yml")
fi

# The parent keeps fd 9 open for the entire run. The kernel releases its lock on exit.
exec 9>"$project_state/lock"
python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)'

# Anything that only runs when the volumes are created is part of the key; a
# different key recreates the test volumes so setup changes are always proven.
image_id=$(docker image inspect -f '{{.Id}}' saltation/oracle-ee:19.19 2>/dev/null || echo missing)
mongo_image_id=$(docker image inspect -f '{{.Id}}' mongo:8.0.38 2>/dev/null || echo missing)
setup_key=$(python3 - "$root" "$image_id" "$mongo_image_id" <<'PY'
import hashlib, pathlib, re, sys
root = pathlib.Path(sys.argv[1])
h = hashlib.sha256((sys.argv[2] + "\n" + sys.argv[3]).encode())
compose_text = (root / "infra/compose/compose.yml").read_text()
for line in compose_text.splitlines():
    if re.search(r"\bINIT_(SGA|PGA)_SIZE\b", line):
        h.update(line.strip().encode())
for p in sorted([*root.glob("infra/oracle/setup/*"), *root.glob("infra/mongo/init/*"), root / "infra/oracle/build.sh"]):
    if p.is_file():
        h.update(p.name.encode()); h.update(p.read_bytes())
print(h.hexdigest())
PY
)

gen() { python3 -c 'import secrets, string; a = string.ascii_letters + string.digits; print("".join(secrets.choice(a) for _ in range(20)))'; }
recreate=no
if [ ! -f "$env_file" ]; then
  if [[ "$restored_outbox_mode" != 0 ]]; then
    echo 'restored outbox: prepared integration environment is missing' >&2
    exit 1
  fi
  recreate=yes
  umask 077
  cat >"$env_file" <<ENV
SALTATION_CORE_RPC_TOKEN=$(gen)
SALTATION_CORE_PRODUCT_SIGNING_KEY=$(gen)
ORACLE_PWD=It$(gen)1
SALTATION_DB_PASSWORD=It$(gen)1
MONGO_ROOT_PASSWORD=$(gen)
MONGO_BANK_PASSWORD=$(gen)
MONGO_GENERATOR_PASSWORD=$(gen)
GRAFANA_ADMIN_PASSWORD=$(gen)
SALTATION_API_BASE=http://bank:8080
SALTATION_CORS_ORIGINS=http://web:8088
ORACLE_PUBLISH=127.0.0.1:
MONGO_PUBLISH=127.0.0.1:
BANK_PUBLISH=127.0.0.1:
BANK_METRICS_PUBLISH=127.0.0.1:
WEB_PUBLISH=127.0.0.1:
GRAFANA_PUBLISH=127.0.0.1:
SETUP_KEY=
ENV
else
  if ! grep -q '^SALTATION_CORE_RPC_TOKEN=' "$env_file"; then
    printf '\nSALTATION_CORE_RPC_TOKEN=%s\n' "$(gen)" >>"$env_file"
  fi
  if ! grep -q '^SALTATION_CORE_PRODUCT_SIGNING_KEY=' "$env_file"; then
    printf '\nSALTATION_CORE_PRODUCT_SIGNING_KEY=%s\n' "$(gen)" >>"$env_file"
  fi
fi
# set_env NAME VALUE: replaces one line of the env file.
set_env() {
  python3 - "$env_file" "$1" "$2" <<'PY'
import pathlib, sys
p, name, value = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
lines = [l for l in p.read_text().splitlines() if not l.startswith(name + "=")]
p.write_text("\n".join(lines + [f"{name}={value}"]) + "\n")
PY
}

for credential in SALTATION_SIM_TOKEN SALTATION_INTERNAL_TOKEN; do
  if ! grep -q "^${credential}=." "$env_file"; then
    set_env "$credential" "$(gen)"
  fi
done
set -a; . "$env_file"; set +a

# Keep clock-independent wall-clock CI suites immune to 00:00-00:30 KST; F-27a is proven
# explicitly with maintenance_minutes=30 in bank/tests/backfill.rs.
export SALTATION_MAINTENANCE_MINUTES="$maintenance_minutes"
set_env SALTATION_MAINTENANCE_MINUTES "$SALTATION_MAINTENANCE_MINUTES"
set_env BANK_METRICS_PUBLISH "127.0.0.1:"

# Identity of the database volumes. Volumes created by anything else (another
# version of this script, a manual `down -v`) hold other passwords, so a
# mismatch also recreates them.
volumes_key() {
  docker volume inspect -f '{{.Name}} {{.CreatedAt}}' "${project}_oradata" "${project}_mongodata" 2>/dev/null | cksum | cut -d' ' -f1
}

reset_schema() {
  { echo "SET VERIFY OFF"; echo "DEFINE pw = \"$SALTATION_DB_PASSWORD\""; cat "$root/infra/oracle/reset_schema.sql"; } \
    | "${compose[@]}" exec -T -e ORACLE_SID=ORCLCDB oracle sqlplus -s / as sysdba >/dev/null
  "${compose[@]}" exec -T mongo mongosh --quiet -u root -p "$MONGO_ROOT_PASSWORD" --authenticationDatabase admin --eval '
for (const name of ["bank_logs", "truth"]) {
  const d = db.getSiblingDB(name);
  for (const c of d.getCollectionNames()) {
    if (!c.startsWith("system.")) d.getCollection(c).drop();
  }
  const raw = d.getUsers();
  const users = Array.isArray(raw) ? raw : (raw.users || []);
  for (const u of users) {
    if (u.user.startsWith("stage6_verifier_")) d.dropUser(u.user);
  }
}
' >/dev/null
  # Prune stale rotated bank app.log files while bank is stopped so a partial
  # JSON line from an interrupted run cannot poison subsequent verifiers.
  "${compose[@]}" stop alloy >/dev/null
  if docker volume inspect "${project}_applogs" >/dev/null 2>&1; then
    docker run --rm --label "com.docker.compose.project=$project" --label "com.docker.compose.oneoff=True" \
      -v "${project}_applogs:/var/log/saltation" oraclelinux:9-slim \
      sh -c 'rm -f /var/log/saltation/app*.log /var/log/saltation/core/app*.log' >/dev/null 2>&1 || true
  fi
  if docker volume inspect "${project}_alloydata" >/dev/null 2>&1; then
    docker run --rm --label "com.docker.compose.project=$project" --label "com.docker.compose.oneoff=True" \
      -v "${project}_alloydata:/var/lib/alloy/data" oraclelinux:9-slim \
      sh -c 'rm -f /var/lib/alloy/data/loki.source.file.*/positions.yml' >/dev/null
  fi
}

build_stamps=$(mktemp -d)
bg_pids=()
cleanup_it() {
  local rc=$? pid
  trap - EXIT INT TERM HUP
  for pid in "${bg_pids[@]+"${bg_pids[@]}"}"; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$build_stamps" >/dev/null 2>&1 || true
  if [[ "${restored_outbox_mode:-0}" == 0 ]]; then
    docker rm -f "$cargo_name" >/dev/null 2>&1 || true
    docker ps -aq --filter "label=com.docker.compose.project=$project" --filter "label=com.docker.compose.oneoff=True" \
      | xargs -r docker rm -f >/dev/null 2>&1 || true
    "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null 2>&1 || true
    if [[ -z "$candidate_image" ]]; then
      "${compose[@]}" start oracle mongo >/dev/null 2>&1 || true
      reset_schema >/dev/null 2>&1 || true
    fi
    # Stop oracle and mongo on exit (keeping warm volumes intact) so idle CI
    # databases do not consume ~6-8 GB RAM or block check_compose_budget runtime.
    "${compose[@]}" stop oracle mongo >/dev/null 2>&1 || true
    if [[ "$target" == classic-e2e ]]; then
      "${compose[@]}" stop kafka namenode datanode resourcemanager nodemanager >/dev/null 2>&1 || true
    fi
  fi
  exit "$rc"
}
trap cleanup_it EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

if [[ "$restored_outbox_mode" == 0 ]]; then
  if [ "${2:-}" = "--fresh" ] || [ "$recreate" = yes ] || [ "${SETUP_KEY:-}" != "$setup_key" ] \
    || [ "${VOLUMES_KEY:-}" != "$(volumes_key)" ]; then
    echo "it-oracle: creating fresh test volumes"
    "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
    set_env SETUP_KEY "$setup_key"
  else
    echo "it-oracle: reusing the test database"
  fi

  # Leftovers from a cancelled run: the cargo container, one-off tool containers,
  # a stopped MongoDB (outbox-outage), and application containers whose relay
  # would drain the outbox under the database tests.
  docker rm -f "$cargo_name" >/dev/null 2>&1 || true
  docker ps -aq --filter "label=com.docker.compose.project=$project" --filter "label=com.docker.compose.oneoff=True" \
    | xargs -r docker rm -f >/dev/null 2>&1 || true
  case "$target" in
    observability|e2e) ;;
    *) "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null 2>&1 || true ;;
  esac
  "${compose[@]}" up -d --wait --wait-timeout 3600 oracle mongo
  [ "${VOLUMES_KEY:-}" = "$(volumes_key)" ] || set_env VOLUMES_KEY "$(volumes_key)"
else
  restored_outbox_stack="$(tune_restored_outbox_stack)" || exit 1
fi

ensure_bank_image() {
  if [[ -n "$candidate_image" && -n "$candidate_bank_image" ]]; then
    return
  fi
  if [ ! -f "$build_stamps/bank" ]; then
    "${compose[@]}" build bank >/dev/null
    : > "$build_stamps/bank"
  fi
}

ensure_web_image() {
  if [ ! -f "$build_stamps/web" ]; then
    "${compose[@]}" build web >/dev/null
    : > "$build_stamps/web"
  fi
}

ensure_generator_image() {
  if [[ -n "$candidate_image" ]]; then
    return
  fi
  if [ ! -f "$build_stamps/generator" ]; then
    "${compose[@]}" --profile tools build generator >/dev/null
    : > "$build_stamps/generator"
  fi
}

dev_image_built=no
dev_image() {
  if [ "$dev_image_built" = no ]; then
    docker build -q --target dev -t saltation/bank-dev:local "$root/bank" >/dev/null || return
    cargo_cache_capacity saltation/bank-dev:local "$root/scripts/dev" || return
    dev_image_built=yes
  fi
}

# cargo_test <test>... [-- <test args>]: runs the named integration test targets
# in one cargo invocation (single-threaded) in a container named for cleanup.
cargo_test() {
  local tests=() args=()
  while [ $# -gt 0 ] && [ "$1" != -- ]; do tests+=(--test "$1"); shift; done
  [ "${1:-}" = -- ] && { shift; args=("$@"); }
  local extra_env=()
  [ -n "${OUTBOX_OUTAGE_TEST:-}" ] && extra_env=(-e OUTBOX_OUTAGE_TEST)
  [ -n "${E2E_SINCE:-}" ] && extra_env=(-e E2E_SINCE -e MONGO_TRUTH_URI -e E2E_ATM -v "${project}_applogs:/var/log/saltation:ro")
  if [ -n "${GENERATOR_BC_FIXTURE:-}" ]; then extra_env+=(-e GENERATOR_BC_FIXTURE -e MONGO_TRUTH_URI); fi
  if [ -n "${GENERATOR_CARDS_FIXTURE:-}" ]; then extra_env+=(-e GENERATOR_CARDS_FIXTURE -e MONGO_TRUTH_URI); fi
  if [ -n "${GENERATOR_BEHAVIOR_FIXTURE:-}" ]; then extra_env+=(-e GENERATOR_BEHAVIOR_FIXTURE -e MONGO_TRUTH_URI); fi
  if [ -n "${GENERATOR_SCENARIOS_FIXTURE:-}" ]; then
    extra_env+=(-e GENERATOR_SCENARIOS_FIXTURE -e MONGO_TRUTH_URI -e SALTATION_LOG_DIR=/var/log/saltation
      -e SALTATION_PUBLIC_URL=http://bank:8080 -e SALTATION_GENERATOR_URL=http://bank:8080
      -v "${project}_applogs:/var/log/saltation:ro")
  fi
  if [ -n "${GENERATOR_LIFECYCLE_FIXTURE:-}" ]; then
    extra_env+=(-e GENERATOR_LIFECYCLE_FIXTURE -e MONGO_TRUTH_URI -e SALTATION_LOG_DIR=/var/log/saltation
      -v "${project}_applogs:/var/log/saltation:ro")
  fi
  extra_env+=(-e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}")
  [ -z "${ORA_SDTZ:-}" ] || extra_env+=(-e ORA_SDTZ)
  [ -z "${TUNE_SEED_AT:-}" ] || extra_env+=(-e TUNE_SEED_AT)
  [ "${SALTATION_TEST_EXPECT_LIVE:-}" = 1 ] && extra_env+=(-e SALTATION_TEST_EXPECT_LIVE=1)
  if [ -n "${TUNE_COVERAGE_OUT:-}" ]; then
    extra_env+=(-e "TUNE_COVERAGE_OUT=/coverage/$(basename "$TUNE_COVERAGE_OUT")" -v "$(dirname "$TUNE_COVERAGE_OUT"):/coverage")
  fi
  dev_image || return
  cargo_container --rm --name "$cargo_name" --network "${project}_data" \
    -e SALTATION_DB_USER="${IT_DB_USER:-saltation}" -e SALTATION_DB_PASSWORD -e SALTATION_DB_CONNECT=oracle:1521/ORCLPDB1 -e SALTATION_DB_ACQUIRE_MS=10000 -e SALTATION_CORS_ORIGINS=http://localhost:8088 \
    -e SALTATION_SIM_TOKEN -e SALTATION_INTERNAL_TOKEN -e SALTATION_CORE_PRODUCT_SIGNING_KEY -e MONGO_URI="${IT_MONGO_URI:-mongodb://bank:${MONGO_BANK_PASSWORD}@mongo:27017/bank_logs}" ${extra_env[@]+"${extra_env[@]}"} \
    -v "$root/bank":/src -w /src -v "$root/contracts":/contracts:ro -e CONTRACTS_DIR=/contracts -v saltation-cargo-registry:/root/.cargo/registry -v saltation-cargo-target-guarded-v1:/target -v "$root/scripts/dev":/repo-scripts:ro \
    saltation/bank-dev:local python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile debug -- cargo test --locked "${tests[@]}" -- --test-threads=1 ${args[@]+"${args[@]}"}
}

bench_snapshot() {
  local stem="$1"
  shift
  "$@" "${compose[@]}" exec -T -e ORACLE_SID=ORCLCDB oracle sqlplus -s / as sysdba >"$stem.txt" <<SQL
WHENEVER SQLERROR EXIT FAILURE
WHENEVER OSERROR EXIT FAILURE
SET VERIFY OFF
DEFINE bench_user = '${BENCH_SNAPSHOT_USER:-SALTATION}'
SET PAGES 0 LINES 1000 FEEDBACK OFF HEADING OFF TRIMSPOOL ON
ALTER SESSION SET CONTAINER=ORCLPDB1;
SELECT 'startup '||TO_CHAR(startup_time,'YYYYMMDDHH24MISS') FROM v\$instance;
SELECT 'sys '||REPLACE(name,' ','_')||' '||value FROM v\$sysstat WHERE name IN ('user commits', 'user rollbacks', 'redo size', 'redo writes', 'redo synch writes', 'redo synch time', 'SQL*Net roundtrips to/from client', 'parse count (total)', 'parse count (hard)', 'execute count', 'logons cumulative', 'user calls');
SELECT 'sev '||s.sid||' '||s.serial#||' '||REPLACE(e.event,' ','_')||' '||e.total_waits||' '||e.time_waited_micro FROM v\$session s JOIN v\$session_event e ON e.sid=s.sid WHERE s.username='&bench_user';
SELECT 'sst '||s.sid||' '||s.serial#||' '||REPLACE(n.name,' ','_')||' '||t.value FROM v\$session s JOIN v\$sesstat t ON t.sid=s.sid JOIN v\$statname n ON n.statistic#=t.statistic# WHERE s.username='&bench_user' AND n.name IN ('user commits', 'user rollbacks', 'redo size', 'redo writes', 'redo synch writes', 'redo synch time', 'SQL*Net roundtrips to/from client', 'parse count (total)', 'parse count (hard)', 'execute count', 'logons cumulative', 'user calls');
SELECT 'hist '||REPLACE(event,' ','_')||' '||wait_time_milli||' '||wait_count FROM v\$event_histogram WHERE event IN ('log file sync','log file parallel write');
SELECT 'sysev '||REPLACE(event,' ','_')||' '||total_waits||' '||time_waited_micro FROM v\$system_event WHERE event IN ('log file sync','log file parallel write');
SELECT 'sql|'||sql_id||'|'||child_number||'|'||executions||'|'||buffer_gets||'|'||disk_reads||'|'||rows_processed||'|'||cpu_time||'|'||elapsed_time||'|'||RAWTOHEX(child_address)||':'||last_load_time||':'||invalidations||'|'||REPLACE(REPLACE(REPLACE(SUBSTR(sql_text,1,60),CHR(10),' '),CHR(13),' '),'|',' ') FROM v\$sql WHERE parsing_schema_name='&bench_user';
EXIT
SQL
}

# Requests and acknowledgements delimit only the measured benchmark window.
bench_snapshot_watch() {
  local directory="$1" request stem
  while :; do
    for request in "$directory"/snap-*-run*-start.req "$directory"/snap-*-run*-end.req; do
      [ -f "$request" ] || continue
      stem="${request%.req}"
      [ ! -f "$stem.ack" ] || continue
      if bench_snapshot "$stem"; then
        if [ "${BENCH_CAPTURE:-}" = 1 ]; then
          tune_window "$stem" || continue
        fi
        touch "$stem.ack"
      fi
    done
    sleep 0.1
  done
}

# Each workload/run has its own resource-limited process. Only empty-schema runs reset.
driver_bench() {
  : "${BENCH_DRIVER:?BENCH_DRIVER is required}"
  local runs="${BENCH_RUNS:-3}" entries entry workload concurrency run failed=0 output
  case "$BENCH_DRIVER" in *[!a-zA-Z0-9._-]*|'') echo "invalid BENCH_DRIVER" >&2; return 2 ;; esac
  case "$runs" in *[!0-9]*|''|0) echo "BENCH_RUNS must be positive" >&2; return 2 ;; esac
  local oracle_container oracle_limits oracle_cpus oracle_memory
  oracle_container=$("${compose[@]}" ps -q oracle)
  oracle_limits=$(docker inspect --format '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}' "$oracle_container")
  read -r oracle_cpus oracle_memory <<<"$(python3 - "$oracle_limits" <<'LIMITS'
from decimal import Decimal
import sys
cpu, memory = map(int, sys.argv[1].split())
print(format(Decimal(cpu) / Decimal(1000000000), 'f') if cpu else 'unlimited',
      str(memory) if memory else 'unlimited')
LIMITS
)"
  local bench_env=() watcher="" bench_user=saltation
  if [ "${BENCH_POPULATED:-}" = 1 ]; then
    bench_user=saltation_tune
    bench_env+=(-e BENCH_POPULATED=1 -e "TUNE_OUTBOX_LONG=${TUNE_OUTBOX_LONG:-500000}")
  fi
  if [ "${BENCH_RATE+x}" = x ]; then
    case "$BENCH_RATE" in *[!0-9]*|'') echo "BENCH_RATE must be a positive integer" >&2; return 2 ;; esac
    [[ "$BENCH_RATE" =~ [1-9] ]] || { echo "BENCH_RATE must be a positive integer" >&2; return 2; }
    bench_env+=(-e "BENCH_RATE=$BENCH_RATE")
  fi
  if [ "${BENCH_ORA_SNAP:-}" = 1 ]; then
    bench_env+=(-e BENCH_ORA_SNAP=1)
  fi
  [ -z "${BENCH_SECS:-}" ] || bench_env+=(-e "BENCH_SECS=$BENCH_SECS")
  [ -z "${BENCH_WARMUP_SECS:-}" ] || bench_env+=(-e "BENCH_WARMUP_SECS=$BENCH_WARMUP_SECS")
  entries=(lookup:8 balance:8 history:8 transfer:1 transfer:8 transfer:32 transfer:64 duplicate:200 outbox:1)
  if [ "${BENCH_POPULATED:-}" = 1 ]; then
    entries+=(transfer_hot:32 transfer_hot:64 history_recent_first_shallow:8 history_recent_first_deep:8 history_recent_deep_shallow:8 history_recent_deep_deep:8 history_old_first_shallow:8 history_old_first_deep:8 history_old_deep_shallow:8 history_old_deep_deep:8 history_filtered_deep:8 outbox_long:1)
  fi
  if [ -n "${BENCH_ONLY:-}" ]; then
    local found=no
    for entry in "${entries[@]}"; do [ "$entry" != "$BENCH_ONLY" ] || found=yes; done
    [ "$found" = yes ] || { echo "invalid BENCH_ONLY" >&2; return 2; }
    entries=("$BENCH_ONLY")
  fi
  if [ "${BENCH_RATE+x}" = x ] && [ -z "${BENCH_ONLY:-}" ]; then
    entries=(lookup:8 balance:8 history:8 transfer:1 transfer:8 transfer:32 transfer:64)
  fi
  output="${BENCH_OUTPUT:-$root/.evidence/driver-bench/$(date -u +%Y%m%dT%H%M%SZ)-$BENCH_DRIVER}"
  if [[ "$restored_outbox_mode" == 0 ]]; then
    mkdir -p "$output"
  else
    mkdir -p "$(dirname "$output")" || return
    mkdir -m 700 -- "$output" || return
    output="$(cd "$output" && pwd -P)" || return
  fi
  dev_image || return
  for entry in "${entries[@]}"; do
    workload="${entry%:*}"; concurrency="${entry#*:}"
    if [ "${BENCH_RATE+x}" = x ]; then
      case "$workload" in
        lookup|balance|history|transfer) ;;
        *) echo "BENCH_RATE only supports lookup, balance, history, transfer" >&2; return 2 ;;
      esac
    fi
    for ((run=1; run<=runs; run++)); do
      echo "driver-bench: $entry run $run"
      if [ "${BENCH_CAPTURE:-}" = 1 ]; then
        tune_reset_outbox "${entry/:/-}-run$run-timed" || { failed=1; break; }
      fi
      if [ "${BENCH_POPULATED:-}" != 1 ]; then
        if ! reset_schema; then failed=1; continue; fi
      fi
      if [[ "$restored_outbox_mode" != 0 ]]; then
        BENCH_SNAPSHOT_USER=SALTATION_TUNE tune_restored_outbox_watch "$output/snap-outbox-1-run$run" "$$" 9>&- &
        watcher=$!
      elif [ "${BENCH_ORA_SNAP:-}" = 1 ]; then
        BENCH_SNAPSHOT_USER="$(printf %s "$bench_user" | tr "[:lower:]" "[:upper:]")" bench_snapshot_watch "$output" 9>&- &
        watcher=$!
        bg_pids+=("$watcher")
      fi
      if ! cargo_container --rm --name "$cargo_name" --network "${project}_data" --cpus 2 --memory 4g \
        -e SALTATION_DB_USER="$bench_user" -e SALTATION_DB_PASSWORD -e SALTATION_DB_CONNECT=oracle:1521/ORCLPDB1 -e SALTATION_DB_ACQUIRE_MS=200 -e SALTATION_CORS_ORIGINS=http://localhost:8088 \
        -e MONGO_URI="mongodb://bank:${MONGO_BANK_PASSWORD}@mongo:27017/bank_logs" \
        ${bench_env[@]+"${bench_env[@]}"} -e BENCH_DRIVER -e BENCH_WORKLOAD="$workload" -e BENCH_CONCURRENCY="$concurrency" -e BENCH_RUN="$run" \
        -e BENCH_ORACLE_CPUS="$oracle_cpus" -e BENCH_ORACLE_MEMORY="$oracle_memory" \
        -e BENCH_CPUS=2 -e BENCH_MEMORY=4g -e BENCH_OUT="/out/${BENCH_RESULT_NAME:-bench.jsonl}" \
        -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" -v "$output":/out \
        -v "$root/bank":/src -w /src -v "$root/contracts":/contracts:ro -e CONTRACTS_DIR=/contracts \
        -v saltation-cargo-registry:/root/.cargo/registry -v saltation-cargo-target-guarded-v1:/target -v "$root/scripts/dev":/repo-scripts:ro \
        saltation/bank-dev:local sh -c 'python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile release -- cargo test --release --locked --test driver_bench -- --ignored --exact driver_bench --nocapture; status=$?; chown -R "$HOST_UID:$HOST_GID" /out; exit "$status"'; then
        failed=1
      fi
      if [ -n "$watcher" ]; then
        if [[ "$restored_outbox_mode" != 0 && "$failed" == 0 ]]; then
          tune_finish_outbox_watcher "$watcher" "$output/snap-outbox-1-run$run-end.ack" || failed=1
        else
          kill "$watcher" 2>/dev/null || true
          wait "$watcher" 2>/dev/null || true
        fi
        watcher=""
      fi
      if [[ "$restored_outbox_mode" != 0 && "$failed" != 0 ]]; then
        break 2
      fi
    done
  done
  echo "driver-bench output: $output/${BENCH_RESULT_NAME:-bench.jsonl}"
  return "$failed"
}

mongo_users() {
  local denied
  "${compose[@]}" exec -T mongo mongosh --quiet -u bank -p "$MONGO_BANK_PASSWORD" --authenticationDatabase bank_logs \
    --eval 'db.getSiblingDB("bank_logs").probe.insertOne({ok:1}); print("bank: bank_logs ok")'
  "${compose[@]}" exec -T mongo mongosh --quiet -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth \
    --eval 'db.getSiblingDB("truth").probe.insertOne({ok:1}); print("generator: truth ok")'
  denied=$("${compose[@]}" exec -T mongo mongosh --quiet -u bank -p "$MONGO_BANK_PASSWORD" --authenticationDatabase bank_logs \
    --eval 'try { db.getSiblingDB("truth").probe.findOne(); print("ALLOWED") } catch (e) { print("DENIED") }')
  [ "$denied" = DENIED ] || { echo "bank user can read truth" >&2; return 1; }
  denied=$("${compose[@]}" exec -T mongo mongosh --quiet -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth \
    --eval 'try { db.getSiblingDB("bank_logs").probe.findOne(); print("ALLOWED") } catch (e) { print("DENIED") }')
  [ "$denied" = DENIED ] || { echo "generator user can read bank_logs" >&2; return 1; }
  echo "mongo-users: each user is denied on the other database"
}

# Stops MongoDB 10 s into the outage test for 120 s, then starts it again.
outbox_outage() {
  ( sleep 10; "${compose[@]}" stop mongo >/dev/null; echo "outage: mongo stopped";
    sleep 120; "${compose[@]}" start mongo >/dev/null; echo "outage: mongo started" ) 9>&- &
  local chaos=$!
  bg_pids+=("$chaos")
  OUTBOX_OUTAGE_TEST=1 cargo_test outbox -- outage_then_full_delivery --nocapture
  wait "$chaos"
}

# Runs the whole stack: a request to the bank must appear in Loki (via
# app.log and Alloy) and in Prometheus, and Grafana must serve the dashboard.
observability() {
  ensure_bank_image
  ensure_web_image
  local start_ns
  start_ns=$(python3 -c 'import time; print(time.time_ns())')
  "${compose[@]}" up -d --no-build --force-recreate --no-deps --wait --wait-timeout 900 bank-core bank web alloy loki prometheus grafana
  local net_edge="${project}_edge" net_obs="${project}_obs" rid
  local oneoff_labels=(--label "com.docker.compose.project=$project" --label "com.docker.compose.oneoff=True")
  rid=$(python3 -c "import secrets; a='0123456789ABCDEFGHJKMNPQRSTVWXYZ'; print('0' + ''.join(secrets.choice(a) for _ in range(25)))")
  local code_healthz code_readyz code_web core_probe
  code_healthz=$(docker run --rm "${oneoff_labels[@]}" --network "$net_edge" curlimages/curl:8.15.0 -sS -o /dev/null -w '%{http_code}' -H "X-Request-Id: $rid" http://bank:8080/healthz)
  [ "$code_healthz" = "200" ] || { echo "observability: expected 200 for bank /healthz, got $code_healthz" >&2; return 1; }
  code_readyz=$(docker run --rm "${oneoff_labels[@]}" --network "$net_edge" curlimages/curl:8.15.0 -sS -o /dev/null -w '%{http_code}' http://bank:8080/readyz)
  [ "$code_readyz" = "200" ] || { echo "observability: expected 200 for bank /readyz, got $code_readyz" >&2; return 1; }
  code_web=$(docker run --rm "${oneoff_labels[@]}" --network "$net_edge" curlimages/curl:8.15.0 -sS -o /dev/null -w '%{http_code}' http://web:8088/healthz)
  [ "$code_web" = "200" ] || { echo "observability: expected 200 for web /healthz, got $code_web" >&2; return 1; }
  core_probe=$(docker run --rm "${oneoff_labels[@]}" --network "$net_edge" curlimages/curl:8.15.0 -sS -o /dev/null -w '%{http_code}' http://bank:8080/core/v1/healthz)
  [ "$core_probe" = "404" ] || { echo "observability: expected 404 for public /core/v1/healthz, got $core_probe" >&2; return 1; }
  echo "observability: sent request $rid"
  local found="" core_found="" i
  for i in $(seq 1 30); do
    found=$(docker run --rm "${oneoff_labels[@]}" --network "$net_obs" curlimages/curl:8.15.0 -fsS -G http://loki:3100/loki/api/v1/query_range \
      --data-urlencode "query={job=\"bank\"} |= \"$rid\"" --data-urlencode "start=$start_ns" --data-urlencode "limit=1" | grep -c "$rid" || true)
    [ "$found" -gt 0 ] && break
    sleep 2
  done
  [ "$found" -gt 0 ] || { echo "observability: request $rid not found in Loki" >&2; return 1; }
  for i in $(seq 1 30); do
    core_found=$(docker run --rm "${oneoff_labels[@]}" --network "$net_obs" curlimages/curl:8.15.0 -fsS -G http://loki:3100/loki/api/v1/query_range \
      --data-urlencode 'query={job="bank-core"}' --data-urlencode "start=$start_ns" --data-urlencode "limit=1" | grep -c '"job":"bank-core"' || true)
    [ "$core_found" -gt 0 ] && break
    sleep 2
  done
  [ "$core_found" -gt 0 ] || { echo "observability: bank-core logs not found in Loki" >&2; return 1; }
  echo "observability: Loki has separate bank ($rid) and bank-core streams"
  local up
  for i in $(seq 1 30); do
    up=$(docker run --rm "${oneoff_labels[@]}" --network "$net_obs" curlimages/curl:8.15.0 -fsS -G http://prometheus:9090/api/v1/query \
      --data-urlencode 'query=sum(bank_http_request_duration_seconds_count) > 0 and on() (up{job="bank",instance="bank:9100"} == 1) and on() (up{job="bank-core",instance="bank-core:9100"} == 1)' | grep -c '"value"' || true)
    [ "$up" -gt 0 ] && break
    sleep 2
  done
  [ "$up" -gt 0 ] || { echo "observability: bank and bank-core metrics not in Prometheus" >&2; return 1; }
  echo "observability: Prometheus scrapes bank and bank-core under separate jobs"
  local dash_ok=0 resp code
  for i in $(seq 1 30); do
    resp=$(docker run --rm "${oneoff_labels[@]}" --network "$net_obs" curlimages/curl:8.15.0 -sS -w $'\n%{http_code}' \
      -u "admin:${GRAFANA_ADMIN_PASSWORD}" \
      "http://grafana:3000/api/dashboards/uid/saltation-bank" 2>/dev/null || true)
    code=$(printf '%s\n' "$resp" | tail -n 1)
    if [ "$code" = "401" ] || [ "$code" = "403" ]; then
      echo "observability: Grafana authentication failed (HTTP $code)" >&2
      return 1
    fi
    if [ "$code" = "200" ] && printf '%s\n' "$resp" | grep -q '"title":"Saltation bank"'; then
      dash_ok=1
      break
    fi
    sleep 2
  done
  [ "$dash_ok" -eq 1 ] || { echo "observability: Grafana dashboard missing (last HTTP ${code:-none})" >&2; return 1; }
  echo "observability: Grafana serves the Saltation bank dashboard"
}

candidate_fixture() {
  local proof="$1"
  "$root/generator/tests/candidate-$proof.sh" "$project" -- "${compose[@]:4}"
}

generator_bc() (
  local_dir=$(mktemp -d)
  trap 'rm -f "$local_dir/fault.jsonl" "$local_dir/resume.jsonl" "$local_dir/verifier.log"; rmdir "$local_dir"' EXIT
  "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null
  reset_schema
  ensure_bank_image
  "${compose[@]}" up -d --no-build --wait --wait-timeout 1800 bank
  ensure_generator_image
  fixture=$(candidate_fixture bc)
  printf '%s\n' "$fixture"
  GENERATOR_BC_FIXTURE="$fixture" MONGO_TRUTH_URI="mongodb://generator:${MONGO_GENERATOR_PASSWORD}@mongo:27017/truth" \
    cargo_test generator_bc -- --ignored --exact generator_bc_recovery_proof 2>&1 | tee "$local_dir/verifier.log"
  grep -Fxq 'test generator_bc_recovery_proof ... ok' "$local_dir/verifier.log"
)

generator_cards() (
  verifier=$(mktemp)
  trap 'rm -f "$verifier"' EXIT
  "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null
  reset_schema
  ensure_bank_image
  "${compose[@]}" up -d --no-build --wait --wait-timeout 1800 bank
  ensure_generator_image
  fixture=$(candidate_fixture cards)
  printf '%s\n' "$fixture"
  GENERATOR_CARDS_FIXTURE="$fixture" MONGO_TRUTH_URI="mongodb://generator:${MONGO_GENERATOR_PASSWORD}@mongo:27017/truth" \
    cargo_test generator_cards -- --ignored --exact generator_cards_proof 2>&1 | tee "$verifier"
  grep -Fxq 'test generator_cards_proof ... ok' "$verifier"
)

generator_behavior() (
  verifier=$(mktemp)
  trap 'rm -f "$verifier"' EXIT
  "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null
  reset_schema
  ensure_bank_image
  "${compose[@]}" up -d --no-build --wait --wait-timeout 1800 bank
  ensure_generator_image
  fixture=$(candidate_fixture behavior)
  printf '%s\n' "$fixture"
  GENERATOR_BEHAVIOR_FIXTURE="$fixture" MONGO_TRUTH_URI="mongodb://generator:${MONGO_GENERATOR_PASSWORD}@mongo:27017/truth" \
    cargo_test generator_behavior -- --ignored --exact generator_behavior_proof 2>&1 | tee "$verifier"
  grep -Fxq 'test generator_behavior_proof ... ok' "$verifier"
)

# Remove only the protected world owned by this proof, after a successful verifier.
# The fixture prefixes and exact roster ranges are reserved for these CI targets.
cleanup_stage6_proof() {
  "${compose[@]}" exec -T -e STAGE6_PROOF_RUN="$1" mongo mongosh --quiet \
    -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth --eval '
const t = db.getSiblingDB("truth");
const id = process.env.STAGE6_PROOF_RUN;
const run = t.runs.findOne({_id:id, kind:"generator-stage6", completed:true});
if (!run || !/^stage6-ci-[0-9A-Z]{26}$/.test(id)) quit(2);
const start = Number(run.inputs.run.start);
const population = Number(run.inputs.config.population);
if (!((start === 71000000 && population === 16) || (start === 73000000 && population === 40))) quit(2);
try {
  t.stage6_leases.insertOne({_id:"bank",run_id:id,owner:"fixture-cleanup"});
} catch (e) { quit(2); }
try {
const slots = Array.from({length:population}, (_, i) => "C" + String(start + i));
t.roster.deleteMany({world_run_id:id,protected:true,customer_no:{$in:slots}});
t.card_networks.deleteMany({_id:{$in:["stage6-card","stage6-oob"]}, world_run_id:id});
t.labels.deleteMany({run_id:id});
t.stage6_operations.deleteMany({run_id:id});
t.stage6_credit.deleteMany({run_id:id});
t.runs.deleteOne({_id:id});
} finally {
  t.stage6_leases.deleteOne({_id:"bank",run_id:id,owner:"fixture-cleanup"});
}
' >/dev/null
}

time_oracle_phase() {
  local phase="$1"
  shift
  local TIMEFORMAT="it-oracle timing: ${phase} wall_seconds=%3R"
  printf 'it-oracle phase: %s\n' "$phase" >&2
  time "$@"
}

generator_stage6() (
  local target="$1" run_id fixture verifier proof verify_user="" verify_password=""
  verifier=$(mktemp)
  cleanup_verifier() {
    rm -f "$verifier"
    if [ -n "$verify_user" ]; then
      "${compose[@]}" exec -T -e STAGE6_VERIFY_USER="$verify_user" mongo mongosh --quiet -u root \
        -p "$MONGO_ROOT_PASSWORD" --authenticationDatabase admin --eval \
        'for (const name of ["truth","bank_logs"]) db.getSiblingDB(name).dropUser(process.env.STAGE6_VERIFY_USER);' \
        >/dev/null
    fi
  }
  trap cleanup_verifier EXIT
  "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null
  time_oracle_phase "generator-$target reset" reset_schema
  ensure_bank_image
  time_oracle_phase "generator-$target bank startup" "${compose[@]}" up -d --no-build --wait --wait-timeout 1800 bank
  time_oracle_phase "generator-$target build generator" ensure_generator_image
  run_id="stage6-ci-$(python3 -c 'import secrets; print(secrets.token_hex(13).upper())')"
  export SALTATION_CANDIDATE_RUN_ID="$run_id"
  verify_user="stage6_verifier_${run_id#stage6-ci-}"
  verify_password=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
  "${compose[@]}" exec -T -e STAGE6_VERIFY_USER="$verify_user" -e STAGE6_VERIFY_PASSWORD="$verify_password" \
    mongo mongosh --quiet -u root -p "$MONGO_ROOT_PASSWORD" --authenticationDatabase admin --eval '
for (const name of ["truth","bank_logs"]) {
  db.getSiblingDB(name).createUser({user:process.env.STAGE6_VERIFY_USER,pwd:process.env.STAGE6_VERIFY_PASSWORD,
                                  roles:[{role:"read",db:name}]});
}' >/dev/null
  export MONGO_TRUTH_URI="mongodb://$verify_user:$verify_password@mongo:27017/truth"
  export IT_MONGO_URI="mongodb://$verify_user:$verify_password@mongo:27017/bank_logs"
  if [ "$target" = scenarios ]; then
    if [[ -n "$candidate_image" ]]; then
      fixture=$(time_oracle_phase "generator-scenarios fixture" candidate_fixture scenarios)
    else
      fixture=$(time_oracle_phase "generator-scenarios fixture" "${compose[@]}" --profile tools run --rm -T \
        generator run-backfill --run-id "$run_id" \
        --first 2025-10-18 --days 4 --customers 16 --start 71000000 --no-normal --workers 4 \
        --annual-quotas '{"A":1,"B":2,"C":2,"D":1}')
    fi
    printf '%s\n' "$fixture"
    GENERATOR_SCENARIOS_FIXTURE="$fixture" \
      time_oracle_phase "generator-scenarios verifier" cargo_test generator_scenarios -- --ignored \
        --exact generator_scenarios_proof 2>&1 | tee "$verifier"
  else
    fixture=$(time_oracle_phase "generator-lifecycle fixture" candidate_fixture lifecycle)
    printf '%s\n' "$fixture"
    GENERATOR_LIFECYCLE_FIXTURE="$fixture" \
      time_oracle_phase "generator-lifecycle verifier" cargo_test generator_lifecycle -- --include-ignored \
        generator_lifecycle_ --show-output 2>&1 | tee "$verifier"
    for proof in generator_lifecycle_rotated_log_order generator_lifecycle_rejects_reversed_switch_times \
      generator_lifecycle_rejects_equal_switch_times; do
      grep -Fxq "test $proof ... ok" "$verifier"
    done
  fi
  grep -Fxq "test generator_${target}_proof ... ok" "$verifier"
  if [[ -n "$candidate_image" ]]; then
    if [[ -n "${SALTATION_CANDIDATE_EVIDENCE_DIR:-}" ]]; then
      cp "$verifier" "$SALTATION_CANDIDATE_EVIDENCE_DIR/bank-verifier.log"
    fi
  else
    cleanup_stage6_proof "$run_id"
  fi
)

# Plan step 10: the whole stack, 1,000 seeded customers, 10 minutes of normal
# transfers from the generator, the Rust end-to-end checks, Prometheus data,
# then a person's flow in the mobile web app with Playwright.
e2e() {
  local since start gen roster phone password to_account atm
  since=$(date -u +%Y-%m-%dT%H:%M:%SZ)
  start=$(( ($(date +%s) % 90000) * 1000 ))
  gen=("${compose[@]}" --profile tools run --rm generator)
  "${compose[@]}" up -d --build --wait --wait-timeout 1800
  "${compose[@]}" --profile tools build generator >/dev/null
  # A new database starts in backfill mode; the run and the browser flow need live time.
  echo "e2e: seeding counterparties and switching to live"
  "${gen[@]}" seed-parties --counterparties 50
  "${gen[@]}" seed-terminals
  "${gen[@]}" clock live
  # Other targets reset the Oracle schema; a roster kept from an earlier run
  # would name customers the bank no longer has.
  "${compose[@]}" exec -T mongo mongosh --quiet -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth \
    --eval 'db.getSiblingDB("truth").roster.deleteMany({})' >/dev/null
  echo "e2e: seeding 1,000 customers from #$start"
  "${gen[@]}" seed --customers 1000 --start "$start"
  echo "e2e: 10 minutes of normal transfers at 5 per second"
  "${gen[@]}" run-normal --minutes "${E2E_MINUTES:-10}" --rate 5
  atm=$("${gen[@]}" atm-smoke)
  E2E_ATM="$atm" MONGO_TRUTH_URI="mongodb://generator:${MONGO_GENERATOR_PASSWORD}@mongo:27017/truth" E2E_SINCE="$since" \
    cargo_test e2e -- --nocapture
  local count
  count=$(docker run --rm --network "${project}_obs" curlimages/curl:8.15.0 -fsS -G http://prometheus:9090/api/v1/query \
    --data-urlencode 'query=sum(bank_http_request_duration_seconds_count{endpoint="/v2.0/transfer/withdraw/fin_num"})' \
    | python3 -c 'import json,sys; r=json.load(sys.stdin)["data"]["result"]; print(int(float(r[0]["value"][1])) if r else 0)')
  [ "$count" -ge 2000 ] || { echo "e2e: Prometheus counted only $count transfers" >&2; return 1; }
  echo "e2e: Prometheus counted $count transfers"
  roster=$("${compose[@]}" exec -T mongo mongosh --quiet -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth \
    --eval "const r = db.getSiblingDB('truth').roster.find({customer_no: {\$gte: 'C' + String($start).padStart(8, '0')}}).sort({customer_no: 1}).limit(2).toArray(); print(r[0].phone + ' ' + r[0].password + ' ' + r[1].account_no)")
  read -r phone password to_account <<<"$roster"
  echo "e2e: browser flow as $phone"
  browser_flow "$phone" "$password" "$to_account" "${E2E_TIMEZONE:-}"
}


# browser_flow <phone> <password> <to_account> [<timezone>]
browser_flow() {
  local phone="$1" password="$2" to_account="$3" timezone="${4:-}"
  [ -n "$phone" ] && [ -n "$password" ] && [ -n "$to_account" ] \
    || { echo "browser-flow: missing fixture credentials" >&2; return 1; }
  local browser_env=()
  [ -z "$timezone" ] || browser_env+=(-e "E2E_TIMEZONE=$timezone")
  docker run --rm --label "com.docker.compose.project=$project" --label "com.docker.compose.oneoff=True" \
    --network "${project}_edge" -v "$root/web":/web-src:ro \
    -v saltation-pnpm-store:/pnpm-store -e npm_config_store_dir=/pnpm-store -e CI=true ${browser_env[@]+"${browser_env[@]}"} \
    -e E2E_BASE_URL=http://web:8088 -e E2E_PHONE="$phone" -e E2E_PASSWORD="$password" -e E2E_TO_ACCOUNT="$to_account" \
    mcr.microsoft.com/playwright:v1.55.0-noble sh -ec '
      mkdir -p /tmp/web
      tar -C /web-src --exclude=node_modules --exclude=.git -cf - . | tar -C /tmp/web -xf -
      corepack enable >/dev/null 2>&1
      cd /tmp/web && pnpm install --frozen-lockfile >/dev/null
      cd /tmp/web/apps/mobile && pnpm exec playwright test
    '
}

browser_dates() {
  local start gen roster phone password to_account
  start=$(( ($(date +%s) % 90000) * 1000 ))
  gen=("${compose[@]}" --profile tools run --rm generator)
  "${compose[@]}" stop bank bank-core web alloy loki prometheus grafana >/dev/null
  reset_schema
  ensure_bank_image
  ensure_web_image
  "${compose[@]}" up -d --no-build --wait --wait-timeout 1800 bank web
  ensure_generator_image
  "${gen[@]}" seed-parties --counterparties 50
  "${gen[@]}" clock live
  "${gen[@]}" seed --customers 2 --start "$start"
  roster=$("${compose[@]}" exec -T mongo mongosh --quiet -u generator -p "$MONGO_GENERATOR_PASSWORD" --authenticationDatabase truth \
    --eval "const r = db.getSiblingDB('truth').roster.find({customer_no: {\$gte: 'C' + String($start).padStart(8, '0')}}).sort({customer_no: 1}).limit(2).toArray(); print(r[0].phone + ' ' + r[0].password + ' ' + r[1].account_no)")
  read -r phone password to_account <<<"$roster"
  [ -n "$phone" ] && [ -n "$password" ] && [ -n "$to_account" ] \
    || { echo "browser-dates: missing fixture credentials" >&2; return 1; }
  docker run --rm --label "com.docker.compose.project=$project" --label "com.docker.compose.oneoff=True" \
    --network "${project}_edge" -v "$root/web":/web-src:ro \
    -v saltation-pnpm-store:/pnpm-store -e npm_config_store_dir=/pnpm-store -e CI=true \
    -e E2E_BASE_URL=http://web:8088 -e E2E_PHONE="$phone" -e E2E_PASSWORD="$password" -e E2E_TO_ACCOUNT="$to_account" \
    mcr.microsoft.com/playwright:v1.55.0-noble sh -ec '
      mkdir -p /tmp/web
      tar -C /web-src --exclude=node_modules --exclude=.git -cf - . | tar -C /tmp/web -xf -
      corepack enable >/dev/null 2>&1
      cd /tmp/web && pnpm install --frozen-lockfile >/dev/null
      cd /tmp/web/apps/mobile
      failed=""
      for zone in Etc/GMT+12 Pacific/Kiritimati; do
        echo "browser-dates: browser zone $zone"
        if ! E2E_TIMEZONE="$zone" pnpm exec playwright test; then
          failed="$failed $zone"
        fi
      done
      if [ -n "$failed" ]; then
        echo "browser-dates: failed zones:$failed" >&2
        exit 1
      fi
    '
}

# The db-pool cases that need their own process: another session time zone, and a
# timed exit after closing a warmed pool.
db_pool_isolated() {
  ORA_SDTZ=+00:00 cargo_test db_pool -- --ignored --exact db_pool_rejects_other_time_zones
  # Compile and run once before timing the already-built test process.
  cargo_test db_pool -- --ignored --exact db_pool_close_exits
  local started=$SECONDS
  CARGO_TEST_TIMEOUT=60 cargo_test db_pool -- --ignored --exact db_pool_close_exits
  [ "$((SECONDS - started))" -le 5 ] || { echo "db-pool close process exceeded 5 s" >&2; return 1; }
}

# Plan test-speed step 1: show host load in CI logs (project-scoped containers only).
host_load() {
  echo "it-oracle: host load ($1)"
  uptime || true
  local cids
  cids=$(docker ps -q --filter "label=com.docker.compose.project=$project" 2>/dev/null || true)
  if [ -n "$cids" ]; then
    # shellcheck disable=SC2086
    docker stats --no-stream $cids || true
  fi
}

run_target() {
  case "$1" in
    tune-seed) tune_seed ;;
    tune-capture) tune_capture ;;
    driver-bench) driver_bench ;;
    driver-parity) reset_schema; cargo_test driver_parity ;;
    db-pool)
      cargo_test db_pool
      db_pool_isolated
      ;;
    migrations)  reset_schema; cargo_test migrations ;;
    admin-migrations) cargo_test migrations -- --ignored --exact populated_admin_upgrade ;;
    admin)       cargo_test admin ;;
    tune-migrations) cargo_test migrations -- --ignored --exact tuning::populated_migrations_preserve_data ;;
    tune-coverage)
      local output="$root/.evidence/oracle-tuning/$(date -u +%Y%m%dT%H%M%SZ)-coverage"
      mkdir -p "$output"
      TUNE_COVERAGE_OUT="$output/xplan-coverage.txt" IT_DB_USER=saltation_tune cargo_test driver_bench -- --ignored --exact tune_coverage --nocapture >"$output/coverage.txt" 2>&1
      echo "tune-coverage evidence: $output"
      ;;
    backfill)    reset_schema; cargo_test backfill ;;
    listeners)   cargo_test listeners ;;
    auth)        cargo_test auth ;;
    accounts)    cargo_test accounts ;;
    transfers)   cargo_test transfers ;;
    payees)      cargo_test payees ;;
    outcomes)    cargo_test outcomes ;;
    atm)         cargo_test atm ;;
    card-payments) cargo_test card_payments ;;
    cards)       cargo_test cards ;;
    inbound)     cargo_test inbound ;;
    password_reset) cargo_test password_reset ;;
    deposits) cargo_test deposits ;;
    loans) cargo_test loans ;;
    mydata-tier1) cargo_test mydata_tier1 ;;
    mydata-tier2) cargo_test mydata_tier2 ;;
    outbox)      cargo_test outbox ;;
    outbox-outage) outbox_outage ;;
    observability) observability ;;
    e2e)         e2e ;;
    classic-e2e) classic_e2e ;;
    generator-bc) generator_bc ;;
    generator-cards) generator_cards ;;
    generator-behavior) generator_behavior ;;
    generator-scenarios) generator_stage6 scenarios ;;
    generator-lifecycle) generator_stage6 lifecycle ;;
    browser-dates) browser_dates ;;
    mongo-users) mongo_users ;;
    *) echo "unknown target: $1" >&2; exit 2 ;;
  esac
}

if [[ "$restored_outbox_mode" != 0 ]]; then
  rc=0
  time_oracle_phase "$target" run_target "$target" || rc=$?
  if [[ "$(tune_restored_outbox_stack)" != "$restored_outbox_stack" ]]; then
    echo 'restored outbox: prepared stack changed during the capture; check identity before cleanup' >&2
    exit 1
  fi
  exit "$rc"
fi

if [ "$target" = all ] || [ "$target" = all-with-browser-dates ]; then
  host_load start
  time_oracle_phase mongo-users run_target mongo-users
  time_oracle_phase migrations run_target migrations
  time_oracle_phase backfill-contracts cargo_test listeners auth accounts admin transfers payees cards card_payments inbound password_reset deposits loans mydata_tier1 mydata_tier2 outbox outcomes
  time_oracle_phase backfill run_target backfill
  SALTATION_TEST_EXPECT_LIVE=1 time_oracle_phase live-contracts cargo_test listeners auth accounts admin transfers payees cards card_payments inbound password_reset deposits loans mydata_tier1 mydata_tier2 outbox outcomes atm driver_parity db_pool
  time_oracle_phase db-pool-isolated db_pool_isolated
  time_oracle_phase observability run_target observability
  time_oracle_phase generator-bc run_target generator-bc
  time_oracle_phase generator-cards run_target generator-cards
  time_oracle_phase generator-behavior run_target generator-behavior
  time_oracle_phase generator-scenarios run_target generator-scenarios
  time_oracle_phase generator-lifecycle run_target generator-lifecycle
  if [ "$target" = all-with-browser-dates ]; then
    time_oracle_phase browser-dates run_target browser-dates
  fi
  host_load end
else
  time_oracle_phase "$target" run_target "$target"
fi
