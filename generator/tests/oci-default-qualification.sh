#!/usr/bin/env bash
set -euo pipefail
umask 077

root=$(cd "$(dirname "$0")/../.." && pwd)
helpers="$root/generator/tests/default_qualification"
mode=${1:-}
shift || true
topology=base
if [[ "${1:-}" == --classic ]]; then
  topology=classic
  shift
fi

if [[ "$mode" == verify && "$topology" == base && $# == 1 ]]; then
  exec python3 -B "$helpers/evidence.py" verify "$1"
fi

if [[ $# != 5 || ! "$mode" =~ ^(preflight|qualify|smoke|fault-outbox)$ ||
      ( "$topology" == classic && "$mode" == fault-outbox ) ]]; then
  printf 'Usage: %s {preflight|qualify|smoke} [--classic] PROJECT IMAGE@sha256:DIGEST FIRST_DATE EVIDENCE_DIR CONNECTOR\n' "$0" >&2
  printf '       %s fault-outbox PROJECT IMAGE@sha256:DIGEST FIRST_DATE EVIDENCE_DIR CONNECTOR\n' "$0" >&2
  printf '       %s verify EVIDENCE_DIR\n' "$0" >&2
  exit 2
fi
project=$1
image=$2
first=$3
evidence=$4
connector=$5

if [[ ! "$project" =~ ^saltation-rust-qualification-[a-z0-9]+$ ||
      ! "$image" =~ ^[^@[:space:]]+@sha256:[a-f0-9]{64}$ ]]; then
  printf 'Expected a dedicated qualification project and an immutable image.\n' >&2
  exit 2
fi
python3 -c 'from datetime import date; import sys; date.fromisoformat(sys.argv[1])' "$first"

if [[ "$mode" =~ ^(qualify|fault-outbox)$ && ( "$(uname -s)" != Linux || "$(uname -m)" != aarch64 ) ]]; then
  printf 'OCI qualification requires an ARM64 Linux host.\n' >&2
  exit 2
fi
if [[ "$topology" == classic && "$mode" == smoke && "$(uname -s)" != Linux ]]; then
  printf 'Classic smoke requires Linux access to the private Compose network.\n' >&2
  exit 2
fi

mkdir -m 700 "$evidence"
evidence=$(cd "$evidence" && pwd)
exec > >(tee -a "$evidence/harness.log") 2>&1
runtime=$(mktemp -d)
env_file="$runtime/env"
export SALTATION_OCI_GENERATOR_IMAGE="$image"
base=(docker compose -p "$project" --env-file "$env_file" -f "$root/infra/compose/compose.yml" --profile local --profile tools)
if [[ "$topology" == classic ]]; then
  base+=(-f "$root/infra/compose/classic.yml" -f "$root/infra/compose/classic-bank.yml"
    -f "$root/infra/compose/classic-limits.yml" -f "$root/infra/compose/classic-test.yml")
fi
if [[ "$mode" == smoke && -n "${SALTATION_QUALIFICATION_SMOKE_OVERLAY:-}" ]]; then
  base+=(-f "$SALTATION_QUALIFICATION_SMOKE_OVERLAY")
fi
compose=("${base[@]}" -f "$root/infra/compose/oci-generator.yml")
servers=(oracle mongo bank web alloy loki prometheus grafana)
if [[ "$mode" == fault-outbox ]]; then
  compose+=(-f "$helpers/fault.yml")
  servers=(oracle mongo relay-mongo bank)
fi
driver_name="$project-generator"
event_pid=
monitor_pid=
active_driver=
cleanup() {
  if [[ -n "$monitor_pid" ]]; then kill "$monitor_pid" 2>/dev/null || true; fi
  if [[ -n "$event_pid" ]]; then
    kill "$event_pid" 2>/dev/null || true
    wait "$event_pid" 2>/dev/null || true
    python3 -B "$helpers/evidence.py" events "$runtime/events" "$evidence/events.jsonl" || true
  fi
  if [[ -n "$active_driver" ]]; then docker stop -t 30 "$driver_name" >/dev/null 2>&1 || true; fi
  rm -f "$env_file" "$runtime/events"
  rmdir "$runtime"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

python3 - "$env_file" <<'PY'
from pathlib import Path
from secrets import token_hex
import sys

secret_names = (
    "SALTATION_SIM_TOKEN", "SALTATION_INTERNAL_TOKEN", "SALTATION_CORE_RPC_TOKEN",
    "ORACLE_PWD", "SALTATION_DB_PASSWORD", "MONGO_ROOT_PASSWORD",
    "MONGO_BANK_PASSWORD", "MONGO_GENERATOR_PASSWORD", "GRAFANA_ADMIN_PASSWORD",
)
ports = (
    "ORACLE", "MONGO", "BANK", "BANK_METRICS", "WEB", "GRAFANA",
)
settings = {name: f"Qual{token_hex(10)}1" for name in secret_names}
settings.update({f"{name}_PUBLISH": "127.0.0.1:" for name in ports})
settings.update(
    SALTATION_API_BASE="http://bank:8080",
    SALTATION_CORS_ORIGINS="http://web:8088",
    SALTATION_GEN_SEED="20261112",
)
Path(sys.argv[1]).write_text("".join(f"{name}={value}\n" for name, value in settings.items()))
PY
while IFS='=' read -r key value; do export "$key=$value"; done < "$env_file"
export SALTATION_ARGON2_M_KIB=19456 SALTATION_ARGON2_T_COST=2
export SALTATION_ARGON2_P_COST=1 SALTATION_ARGON2_CONCURRENCY=3 SALTATION_MAINTENANCE_MINUTES=30
export IGGY_HTTP_URL=

preflight_candidate=("${base[@]}" -f "$root/infra/compose/oci-generator.yml")
python3 -B "$helpers/evidence.py" preflight "$image" "$evidence" "$topology" "${base[@]}" -- "${preflight_candidate[@]}"
if [[ "$mode" == preflight ]]; then exit 0; fi

exec 9>"${TMPDIR:-/tmp}/saltation-qualification.lock"
python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)'
python3 -B "$helpers/evidence.py" inventory "$project" "$connector" "$mode"

docker events --filter "label=com.docker.compose.project=$project" --format '{{json .}}' >"$runtime/events" 9>&- &
event_pid=$!
printf '%s\n' "$project" >"$evidence/project.txt"
if [[ "$topology" == classic ]]; then
  "${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 300 kafka
  "${compose[@]}" exec -T kafka bash /opt/saltation/ensure-bank-topic.sh kafka:9092 bank_events 1
  "${compose[@]}" exec -T kafka /opt/kafka/bin/kafka-get-offsets.sh \
    --bootstrap-server kafka:9092 --topic bank_events --time -1 >"$evidence/kafka-before.txt"
  grep -Fxq 'bank_events:0:0' "$evidence/kafka-before.txt"
fi
"${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 3600 "${servers[@]}"
"${compose[@]}" ps -a --format json >"$evidence/services.jsonl"
docker volume ls --filter "label=com.docker.compose.project=$project" --format '{{.Name}}' >"$evidence/volumes.txt"
docker network ls --filter "label=com.docker.compose.project=$project" --format '{{.ID}} {{.Name}}' >"$evidence/networks.txt"

budget=(python3 -B "$root/scripts/ops/check_compose_budget.py" runtime --project "$project" --effective --external-connector "$connector")
if [[ "$topology" == classic ]]; then budget+=(--classic); fi
if [[ "$mode" == qualify ]]; then
  python3 -B "$helpers/evidence.py" normalize-cpu "$evidence" "$project" "${compose[@]}"
  "${budget[@]}" --plan-driver generator >"$evidence/budget-before.txt"
fi
if [[ "$topology" == classic ]]; then
  bank_ip=$(docker inspect -f "{{(index .NetworkSettings.Networks \"${project}_internal\").IPAddress}}" \
    "$("${compose[@]}" ps -q bank)")
  endpoint="$bank_ip:8080"
  for probe in clock outbox; do
    curl --noproxy '*' --fail --silent --show-error --max-time 10 \
      -H "X-Sim-Token: $SALTATION_SIM_TOKEN" -H "X-Internal-Token: $SALTATION_INTERNAL_TOKEN" \
      "http://$endpoint/internal/v1/$probe" >/dev/null
  done
else
  endpoint=$("${compose[@]}" port bank 8080)
  if [[ ! "$endpoint" =~ ^127\.0\.0\.1:[0-9]+$ ]]; then
    printf 'Bank listener must be loopback-only.\n' >&2
    exit 1
  fi
fi
run_id=$project
customers=20000
days=9
quotas='{"A":2,"B":2,"C":2,"D":1,"E":2,"F":2,"G":2,"lookalike":7}'
if [[ "$mode" == smoke ]]; then
  customers=16
  days=1
  quotas='{}'
fi
python3 -B "$helpers/evidence.py" inputs "$evidence" "$mode" "$run_id" "$first" "$days" "$customers" "$quotas"
"${compose[@]}" run --pull never --no-deps -T -d --name "$driver_name" generator \
  run-backfill --run-id "$run_id" --first "$first" --days "$days" \
  --customers "$customers" --annual-quotas "$quotas" --normal >"$evidence/driver-id.txt"
active_driver=1
if [[ "$mode" == qualify ]]; then
  python3 -B "$helpers/evidence.py" normalize-cpu "$evidence" "$project" "${compose[@]}"
  "${budget[@]}" >"$evidence/budget-active.txt"
fi
python3 -B "$helpers/evidence.py" monitor "$evidence" "$endpoint" "$project" "$connector" "$driver_name" 9>&- &
monitor_pid=$!
if [[ "$mode" == fault-outbox ]]; then
  python3 -B "$helpers/evidence.py" fault "$evidence" "$endpoint" "$driver_name" "$run_id" "${compose[@]}"
fi
docker logs --follow "$driver_name" >"$evidence/generator.log" 2>&1
driver_status=$(docker wait "$driver_name")
active_driver=
monitor_status=0
wait "$monitor_pid" || monitor_status=$?
monitor_pid=
kill -0 "$event_pid"
kill "$event_pid" 2>/dev/null || true
wait "$event_pid" 2>/dev/null || true
event_pid=
python3 -B "$helpers/evidence.py" events "$runtime/events" "$evidence/events.jsonl"
printf '%s\n' "$driver_status" >"$evidence/driver-exit.txt"
printf '%s\n' "$monitor_status" >"$evidence/monitor-exit.txt"
[[ "$driver_status" == 0 ]]
log_host=127.0.0.1
if [[ "$mode" == fault-outbox ]]; then log_host=relay-mongo; fi
"${compose[@]}" exec -T -e "QUALIFICATION_RUN=$run_id" -e "QUALIFICATION_LOG_HOST=$log_host" \
  mongo mongosh --quiet --nodb --eval "$(cat "$helpers/truth.js")" >"$evidence/truth.txt"
python3 -B "$helpers/evidence.py" oracle "$evidence" "${compose[@]}"
if [[ "$topology" == classic ]]; then
  "${compose[@]}" exec -T kafka /opt/kafka/bin/kafka-get-offsets.sh \
    --bootstrap-server kafka:9092 --topic bank_events --time -1 >"$evidence/kafka-after.txt"
  "${compose[@]}" exec -T kafka /opt/kafka/bin/kafka-get-offsets.sh \
    --bootstrap-server kafka:9092 --topic bank_events --time -2 >"$evidence/kafka-earliest.txt"
  grep -Fxq 'bank_events:0:0' "$evidence/kafka-earliest.txt"
  kafka_end=$(cat "$evidence/kafka-after.txt")
  [[ "$kafka_end" =~ ^bank_events:0:([1-9][0-9]*)$ ]]
  "${compose[@]}" exec -T kafka /opt/kafka/bin/kafka-console-consumer.sh \
    --bootstrap-server kafka:9092 --topic bank_events --partition 0 --offset earliest \
    --max-messages "${BASH_REMATCH[1]}" --timeout-ms 30000 \
    --formatter-property print.key=true --formatter-property print.value=false >"$evidence/kafka-ids.txt"
  "${compose[@]}" exec -T mongo mongosh --quiet --nodb --eval '
    const password = encodeURIComponent(process.env.MONGO_BANK_PASSWORD);
    const bank = new Mongo("mongodb://bank:" + password + "@127.0.0.1:27017/bank_logs");
    for (const row of bank.getDB("bank_logs").events.find({}, {_id: 1})) print(row._id);
  ' >"$evidence/mongo-event-ids.txt"
fi
[[ "$monitor_status" == 0 ]]
python3 -B "$helpers/evidence.py" verify "$evidence"
