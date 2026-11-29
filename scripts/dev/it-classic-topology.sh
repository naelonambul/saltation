#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
project="${SALTATION_CLASSIC_PROJECT:?set SALTATION_CLASSIC_PROJECT to a dedicated test project}"
[[ "$project" =~ ^saltation-classic-[a-z0-9][a-z0-9-]*$ ]]
compose=(docker compose -p "$project" -f "$root/infra/compose/classic.yml" -f "$root/infra/compose/classic-three.yml")
broker=kafka:9092,kafka2:9092,kafka3:9092
topic=topology-proof
hdfs=("${compose[@]}" exec -T namenode /opt/hadoop/bin/hdfs)
yarn=("${compose[@]}" exec -T resourcemanager /opt/hadoop/bin/yarn)
kafka() {
    local tool="$1"
    shift
    "${compose[@]}" exec -T kafka "/opt/kafka/bin/kafka-$tool.sh" --bootstrap-server "$broker" "$@"
}
await() {
    local attempt
    for attempt in {1..24}; do
        if "$@"; then return; fi
        sleep 5
    done
    return 1
}
three_nodes() {
    "${hdfs[@]}" dfsadmin -report 2>&1 | grep -F 'Live datanodes (3)' &&
    "${yarn[@]}" node -list | grep -F 'Total Nodes:3'
}
three_isr() {
    kafka topics --describe --topic "$topic" |
        grep -E 'Partition:[[:space:]]+0.*Isr:[[:space:]]+[123],[123],[123]([[:space:]]|$)'
}
send_event() {
    printf '%s\n' "$1" |
        kafka console-producer --topic "$topic" --command-property acks=all --sync
}

"${compose[@]}" build namenode
"${compose[@]}" up -d --no-build --wait --wait-timeout 300
await three_nodes
kafka metadata-quorum describe --status
"${compose[@]}" exec -T kafka bash /opt/saltation/ensure-bank-topic.sh "$broker" "$topic" 3
await three_isr
send_event healthy

printf 'replicated\n' | "${hdfs[@]}" dfs -put - /topology-proof
"${hdfs[@]}" fsck /topology-proof -files -blocks -locations | grep -F 'Live_repl=3'
trap '"${compose[@]}" start kafka3 datanode3 nodemanager3' EXIT
"${compose[@]}" stop kafka3 datanode3 nodemanager3
send_event degraded
result=$(kafka console-consumer --topic "$topic" --from-beginning --max-messages 2 --timeout-ms 30000)
[[ "$result" == $'healthy\ndegraded' ]]
[[ "$("${hdfs[@]}" dfs -cat /topology-proof)" == replicated ]]
"${compose[@]}" up -d --no-build --wait --wait-timeout 180 kafka3 datanode3 nodemanager3
trap - EXIT
await three_nodes
await three_isr
