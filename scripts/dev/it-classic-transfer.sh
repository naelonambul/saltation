#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

if (( $# != 6 )); then
    printf 'Usage: %s PROJECT EDGE BANK_REVISION DRIVER DATE EVIDENCE_DIR\n' "$0" >&2
    exit 2
fi
project=$1
edge=$2
revision=$3
binary=$(realpath -e "$4")
first=$5
evidence=$6
[[ "$project" =~ ^saltation-classic-transfer-[a-z0-9]{4,40}$ &&
   "$edge" =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}$ &&
   "$revision" =~ ^[a-f0-9]{40}$ &&
   -x "$binary" && "$(uname -s)/$(uname -m)" == Linux/aarch64 ]]
close_date=$(python3 -c 'from datetime import date,timedelta; import sys; print(date.fromisoformat(sys.argv[1])+timedelta(days=1))' "$first")

exec 9>"/run/user/$(id -u)/$project.lock"
flock -n 9
mkdir -m 700 "$evidence"
evidence=$(realpath -e "$evidence")
runtime=$(mktemp -d)
unit="$project-operator"
active=
finish() {
    local status=$?
    if [[ -n "$active" ]]; then
        systemctl --user stop "$unit.scope" >/dev/null 2>&1 || true
        wait "$active" >/dev/null 2>&1 || true
    fi
    rm -f "$runtime/operator.env" "$runtime/sql.log"
    rmdir "$runtime"
    printf '%s\n' "$status" > "$evidence/exit.txt"
}
trap finish EXIT
trap 'printf "Classic transfer runner stopped at line %s.\n" "$LINENO" >&2' ERR
trap 'exit 130' INT
trap 'exit 143' TERM HUP

docker=(docker --host unix:///var/run/docker.sock)
label="label=com.docker.compose.project=$project"
mapfile -t ids < <("${docker[@]}" ps --no-trunc -q --filter "$label")
[[ "${#ids[@]}" == 9 ]]
"${docker[@]}" inspect -f '{{.Id}} {{index .Config.Labels "com.docker.compose.service"}} {{.HostConfig.NetworkMode}} {{.HostConfig.PublishAllPorts}} {{json .HostConfig.PortBindings}}' "${ids[@]}" >"$evidence/containers.txt"
awk 'NF != 5 || $3 == "host" || $3 == "none" || $3 ~ /^container:/ || $4 != "false" || $5 != "{}" {exit 1}' "$evidence/containers.txt"
services=$(awk '{print $2}' "$evidence/containers.txt" | sort)
[[ "$services" == "$(printf '%s\n' alloy bank grafana kafka loki mongo oracle prometheus web)" ]]
bank=$(awk '$2=="bank" {print $1}' "$evidence/containers.txt")
oracle=$(awk '$2=="oracle" {print $1}' "$evidence/containers.txt")
kafka=$(awk '$2=="kafka" {print $1}' "$evidence/containers.txt")
mongo=$(awk '$2=="mongo" {print $1}' "$evidence/containers.txt")

endpoint() {
    "${docker[@]}" inspect -f "{{(index .NetworkSettings.Networks \"${project}_$2\").IPAddress}}" "$1"
}
setting() {
    "${docker[@]}" inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$1" |
        awk -v key="$2=" 'index($0,key)==1 {print substr($0,length(key)+1); count++}
            END {if (count != 1) exit 1}'
}
bank_ip=$(endpoint "$bank" internal)
metrics_ip=$(endpoint "$bank" obs)
oracle_ip=$(endpoint "$oracle" data)
python3 - "$bank_ip" "$metrics_ip" "$oracle_ip" <<'PY'
from ipaddress import IPv4Address, IPv4Network
import sys

networks = [IPv4Network(cidr) for cidr in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")]
if not all(any(IPv4Address(ip) in network for network in networks) for ip in sys.argv[1:]):
    raise SystemExit("Expected private RFC1918 listeners.")
PY
bank_url="http://$bank_ip:8080"
sim_token=$(setting "$bank" SALTATION_SIM_TOKEN)
internal_token=$(setting "$bank" SALTATION_INTERNAL_TOKEN)
metrics_url="http://$metrics_ip:9100"
oracle_dsn="$oracle_ip:1521/ORCLPDB1"
actual_revision=$("${docker[@]}" inspect -f '{{.Image}}' "$bank" |
    xargs "${docker[@]}" image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}')
[[ "$actual_revision" == "$revision" ]]

owned_volume() {
    local container=$1 volume=$2 destination=$3
    local name="${project}_$volume"
    "${docker[@]}" inspect -f '{{json .Mounts}}' "$container" |
        jq -e --arg name "$name" --arg destination "$destination" \
            '[.[] | select(.Destination == $destination)] | length == 1 and
            (.[0] | .Type == "volume" and .Name == $name and .RW)' >/dev/null
    "${docker[@]}" volume inspect "$name" |
        jq -e --arg project "$project" --arg volume "$volume" \
            '.[0] | .Driver == "local" and ((.Options // {}) | length == 0) and
            .Labels["com.docker.compose.project"] == $project and .Labels["com.docker.compose.volume"] == $volume' >/dev/null
    [[ "$("${docker[@]}" ps --all --no-trunc -q --filter "volume=$name")" == "$container" ]]
}

fixture_binding() {
    local network id schema
    [[ "$(endpoint "$bank" internal)" == "$bank_ip" ]]
    [[ "$(endpoint "$bank" obs)" == "$metrics_ip" ]]
    [[ "$(endpoint "$oracle" data)" == "$oracle_ip" ]]
    [[ "$(setting "$bank" SALTATION_DB_CONNECT)" == oracle:1521/ORCLPDB1 ]]
    schema=$(setting "$bank" SALTATION_DB_USER)
    [[ "${schema^^}" == SALTATION ]]
    "${docker[@]}" inspect -f '{{json .HostConfig}}' "$bank" |
        jq -e '((.ExtraHosts // []) | length == 0) and ((.Links // []) | length == 0)' >/dev/null
    "${docker[@]}" inspect -f '{{json .NetworkSettings.Networks}}' "$bank" |
        jq -e --arg project "$project" 'keys == (["classic_data","data","edge","internal","obs"] | map($project + "_" + .))' >/dev/null
    for network in classic_data data edge internal obs; do
        "${docker[@]}" network inspect "${project}_$network" | jq -e \
            --arg project "$project" --arg network "$network" \
            --arg bank "$bank" --arg oracle "$oracle" --arg kafka "$kafka" --arg mongo "$mongo" --arg oracle_ip "$oracle_ip" \
            --arg bank_ip "$bank_ip" --arg metrics_ip "$metrics_ip" \
            --slurpfile inventory <(awk '{print $1}' "$evidence/containers.txt" | jq -R .) \
            '.[0] | .Driver == "bridge" and .Scope == "local" and
            .Labels["com.docker.compose.project"] == $project and
            .Labels["com.docker.compose.network"] == $network and
            (.Containers | has($bank) and (keys - $inventory | length == 0) and
            (if $network == "data" then
                has($oracle) and has($mongo) and (.[$oracle].IPv4Address | split("/")[0] == $oracle_ip)
            elif $network == "classic_data" then has($kafka) and length == 2
            elif $network == "internal" then (.[$bank].IPv4Address | split("/")[0] == $bank_ip)
            elif $network == "obs" then (.[$bank].IPv4Address | split("/")[0] == $metrics_ip)
            else true end))' >/dev/null
    done
    "${docker[@]}" inspect -f '{{json .NetworkSettings.Networks}}' "$oracle" |
        jq -e --arg net "${project}_data" 'keys == [$net] and (.[$net].Aliases | index("oracle") != null)' >/dev/null
    "${docker[@]}" inspect -f '{{json .NetworkSettings.Networks}}' "$mongo" |
        jq -e --arg net "${project}_data" 'keys == [$net] and (.[$net].Aliases | index("mongo") != null)' >/dev/null
    for id in "${ids[@]}"; do
        "${docker[@]}" inspect -f '{{json .NetworkSettings.Networks}}' "$id" |
            jq -e --arg id "$id" --arg oracle "$oracle" --arg mongo "$mongo" \
                'all(.[]; ((.Aliases // []) + (.DNSNames // [])) |
                ((index("oracle") == null or $id == $oracle) and
                (index("mongo") == null or $id == $mongo)))' >/dev/null
    done
    [[ "$(setting "$bank" MONGO_HOST)" == mongo:27017 && "$(setting "$bank" MONGO_DB)" == bank_logs ]]
    "${docker[@]}" inspect -f '{{json .Config.Env}}' "$bank" |
        jq -e 'all(.[]; (startswith("MONGO_URI=") | not) and
            ((startswith("IGGY_HTTP_URL=") | not) or . == "IGGY_HTTP_URL="))' >/dev/null
    "${docker[@]}" inspect -f '{{json .Mounts}}' "$oracle" |
        jq -e '[.[] | select(.RW) | .Destination] == ["/opt/oracle/oradata"]' >/dev/null
    owned_volume "$oracle" oradata /opt/oracle/oradata
    owned_volume "$mongo" mongodata /data/db
}

fixture_binding
[[ "$(setting "$bank" KAFKA_BOOTSTRAP_SERVERS)" == kafka:9092 ]]
topic=$(setting "$bank" KAFKA_TOPIC)
[[ "$topic" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]{0,248}$ ]]
"${docker[@]}" exec "$kafka" /opt/kafka/bin/kafka-topics.sh --bootstrap-server kafka:9092 \
    --describe --topic "$topic" > "$evidence/kafka-topic.txt" 2>&1
awk -v topic="$topic" '$1 == "Topic:" && $2 == topic && $3 == "Partition:" {
        partitions++
        if ($5 == "Leader:" && $6 ~ /^[0-9]+$/ && $7 == "Replicas:" && $8 == $6 &&
            $9 == "Isr:" && $10 == $6) live++
    }
    END { exit !(partitions == 1 && live == 1) }' \
    "$evidence/kafka-topic.txt"

root=$(git rev-parse --show-toplevel)
PYTHONDONTWRITEBYTECODE=1 python3 - "$root" "$edge" "${ids[@]}" > "$evidence/configured-limits.json" <<'PY'
from collections import defaultdict
from fractions import Fraction
import json
from pathlib import Path
import subprocess
import sys

root, edge, *ids = sys.argv[1:]
sys.path.insert(0, root + "/scripts/ops")
from check_compose_budget import CONNECTOR_RESERVATION, render_compose, static_limits

services = render_compose(classic=True)["services"]
records = json.loads(subprocess.check_output(
    ["docker", "--host", "unix:///var/run/docker.sock", "inspect", *ids, edge], text=True
))
limits = {}
ancestor_totals = defaultdict(lambda: [Fraction(), 0])
cgroup_root = Path("/sys/fs/cgroup")
for index, record in enumerate(records):
    host = record["HostConfig"]
    if index == len(ids):
        name = edge
        expected = CONNECTOR_RESERVATION
        if record["Name"] != "/" + edge or not record["State"]["Running"]:
            raise SystemExit("Classic edge connector is missing or inactive.")
    else:
        name = record["Config"]["Labels"]["com.docker.compose.service"]
        expected = static_limits(name, services[name])
    cpu = Fraction(host["NanoCpus"], 10**9)
    if abs(cpu - Fraction(expected.cpu)) >= Fraction(1, 10**6) or host["Memory"] != expected.memory:
        raise SystemExit(f"{name} has different limits from the approved Classic profile.")
    limits[name] = {"cpus": str(expected.cpu), "memory": expected.memory}
    pid = record["State"]["Pid"]
    membership, = [line[4:] for line in Path(f"/proc/{pid}/cgroup").read_text().splitlines()
                   if line.startswith("0::/")]
    group = (cgroup_root / membership).resolve()
    if cgroup_root not in group.parents:
        raise SystemExit(f"{name} is outside the cgroup controller.")
    for parent in group.parents:
        if parent == cgroup_root:
            break
        ancestor_totals[parent][0] += Fraction(expected.cpu)
        ancestor_totals[parent][1] += expected.memory

ancestors = {}
for parent, (cpu, memory) in ancestor_totals.items():
    quota, period = (parent / "cpu.max").read_text().split()
    maximum = (parent / "memory.max").read_text().strip()
    if ((quota != "max" and Fraction(int(quota), int(period)) < cpu) or
            (maximum != "max" and int(maximum) < memory)):
        raise SystemExit("A shared cgroup ancestor constrains the approved Classic allocations.")
    ancestors[str(parent.relative_to(cgroup_root))] = {"cpu": [quota, period], "memory": maximum}
print(json.dumps({"limits": limits, "docker_ancestors": ancestors}, sort_keys=True))
PY

read -r db_user db_password < <(python3 -c 'from secrets import token_hex; print("LOADPROOF_" + token_hex(6).upper(), "Proof" + token_hex(10))')
{
    printf '%s\n' 'whenever sqlerror exit failure' 'whenever oserror exit failure' \
        'set echo off feedback off' 'alter session set container = ORCLPDB1;' \
        'declare n number; begin select count(*) into n from saltation.customer;' \
        'if n <> 0 then raise_application_error(-20001, '"'"'fixture customer table is not empty'"'"'); end if; end;' /
    printf 'create user %s identified by "%s";\n' "$db_user" "$db_password"
    printf 'grant create session to %s;\n' "$db_user"
    for table in sim_clock rollover_run daily_close account account_transaction transaction_request transfer; do
        printf 'grant select on saltation.%s to %s;\n' "$table" "$db_user"
    done
    printf '%s\n' 'exit success'
} | "${docker[@]}" exec -i -e ORACLE_SID=ORCLCDB "$oracle" sqlplus -s -L / as sysdba >"$runtime/sql.log" 2>&1 ||
    { printf 'Could not verify the fresh Oracle fixture or provision its read-only proof account.\n' >&2; exit 1; }

{
    printf 'SALTATION_DB_USER=%q\n' "$db_user"
    printf 'SALTATION_DB_PASSWORD=%q\n' "$db_password"
    printf 'SALTATION_DB_CONNECT=%q\n' "$oracle_dsn"
    printf 'SALTATION_VERIFY_ORACLE_SCHEMA=%q\n' "SALTATION"
    printf 'SALTATION_VERIFY_PROJECT=%q\n' "$project"
    printf 'SALTATION_VERIFY_DOCKER_SOCKET=%q\n' "/var/run/docker.sock"
    printf 'SALTATION_VERIFY_OCI_SHAPE=%q\n' "VM.Standard.A1.Flex"
    printf 'SALTATION_SIM_TOKEN=%q\n' "$sim_token"
    printf 'SALTATION_INTERNAL_TOKEN=%q\n' "$internal_token"
} > "$runtime/operator.env"
unset db_password sim_token
printf '%s\n' "$project" >"$evidence/project.txt"
sha256sum "$binary" >"$evidence/operator.sha256"

clock() {
    local escaped=${internal_token//\\/\\\\}
    escaped=${escaped//\"/\\\"}
    printf 'header = "X-Internal-Token: %s"\n' "$escaped" |
        curl --config - --noproxy '*' --fail --silent --show-error --max-time 180 "$bank_url/internal/v1/clock$1" "${@:2}"
}
set_clock() {
    local day=$1 name=$2
    clock /set -H 'Content-Type: application/json' --data "{\"business_time\":\"${day}T12:00:00+09:00\"}" >"$evidence/$name.json"
    jq -e --arg expected "${day}T12:00:00+09:00" '.mode == "BACKFILL" and .business_time == $expected' \
        "$evidence/$name.json" >/dev/null
}
clock '' >"$evidence/clock-before.json"
jq -e '.mode == "BACKFILL"' "$evidence/clock-before.json" >/dev/null
set_clock "$first" clock-start
mkdir -m 700 "$evidence/reports"
systemd-run --user --quiet --scope --unit="$unit" -p CPUQuota=80% -p MemoryMax=1G \
    bash -c 'set -a; . "$1"; set +a; shift; exec "$@"' _ "$runtime/operator.env" \
    "$binary" --qualify --classic-edge "$edge" --revision "$revision" \
    --bank-url "$bank_url" --metrics-url "$metrics_url" --report-dir "$evidence/reports" --wait-close 600 all \
    >"$evidence/operator.log" 2>&1 &
active=$!
while kill -0 "$active" 2>/dev/null; do
    if grep -Fq 'waiting for normal daily close' "$evidence/operator.log"; then
        fixture_binding
        set_clock "$close_date" clock-close
        break
    fi
    sleep 2
done

status=0
wait "$active" || status=$?
active=
if (( status == 0 )); then
    shopt -s nullglob
    summaries=("$evidence"/reports/*-summary.json)
    if [[ "${#summaries[@]}" != 1 ]] ||
        ! jq -e --arg edge "$edge" --slurpfile configured "$evidence/configured-limits.json" '
            .outcome == "PASS" and
            all(.host.before, .host.after;
                (.containers | length) == ($configured[0].limits | length) and
                all(.containers | to_entries[];
                    . as $member |
                    (if (.key | startswith("saltation/")) then (.key | ltrimstr("saltation/")) else $edge end) as $service |
                    $configured[0].limits[$service] as $expected |
                    $expected != null and
                    ($member.value.memory_limit_bytes == $expected.memory) and
                    (($member.value.cpu_limit_vcpu - ($expected.cpus | tonumber)) | fabs < 0.000001)))' \
            "${summaries[0]}" >/dev/null
    then
        printf 'The monitored Docker snapshots did not attest the approved Classic limits.\n' >&2
        status=2
    fi
fi
exit "$status"
