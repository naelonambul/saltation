#!/usr/bin/env bash
set -euo pipefail
umask 077

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

mode=${1:-}
case "$mode:$#" in
    ingest:2|resume:3|replay:2|export:2|reconcile:2) ;;
    *) fail 'Usage: saltation-verify-bronze {ingest|replay|export|reconcile} EVIDENCE_DIRECTORY or saltation-verify-bronze resume EVIDENCE_DIRECTORY NEW_EVENT_ID' ;;
esac

[[ "$(id -un)" == saltation-classic ]] || fail 'Run saltation-verify-bronze as saltation-classic.'
evidence=$2
prefix="$evidence/$mode"
run_id=$(basename -- "$evidence")
[[ "$run_id" =~ ^[a-z0-9][a-z0-9._-]*$ ]] || fail 'Use a lowercase evidence directory basename.'
mkdir -p -- "$evidence"
[[ ! -e "$prefix.ok" ]] || fail "Evidence already records a successful $mode phase."

if [[ "$mode" == reconcile ]]; then
    [[ -f "$evidence/export.ok" ]] || fail 'Finish export before reconciliation.'
    python3 /opt/saltation-bronze/reconcile-bronze.py "$evidence" | tee "$evidence/reconciliation.json"
    touch "$prefix.ok"
    exit
fi

: "${HADOOP_HOME:?Set HADOOP_HOME to the native Hadoop installation}"
: "${HADOOP_CONF_DIR:?Set HADOOP_CONF_DIR to the native Hadoop configuration}"
: "${KAFKA_BOOTSTRAP_SERVERS:?Set KAFKA_BOOTSTRAP_SERVERS}"
: "${BRONZE_CHECKPOINT:?Set BRONZE_CHECKPOINT to the durable HDFS path}"
export HADOOP_CONF_DIR KAFKA_BOOTSTRAP_SERVERS BRONZE_CHECKPOINT
export YARN_CONF_DIR="$HADOOP_CONF_DIR"
export KAFKA_HEAP_OPTS="${KAFKA_HEAP_OPTS:--Xms64m -Xmx256m}"
durable=${BRONZE_CHECKPOINT%/}
hdfs=("$HADOOP_HOME/bin/hdfs" dfs)
yarn=("$HADOOP_HOME/bin/yarn")

kafka_offset() {
    /opt/kafka/bin/kafka-get-offsets.sh --bootstrap-server "$KAFKA_BOOTSTRAP_SERVERS" \
        --topic bank_events --time "$1" |
        awk -F: '
            NF == 3 && $1 == "bank_events" && $2 == "0" && $3 ~ /^(0|[1-9][0-9]*)$/ { offset = $3 }
            END { if (NR != 1 || offset == "") exit 1; print offset }
        '
}

require_kafka_interval() {
    local earliest latest
    earliest=$(kafka_offset -2)
    latest=$(kafka_offset -1)
    [[ "$earliest" == "$1" && "$latest" == "$2" ]] ||
        fail "Kafka interval changed. Expected [$1, $2), observed [$earliest, $latest)."
}

capture_kafka() {
    local first=$1 end=$2 output=$3 count
    (( end > first && end - first <= 2147483647 )) || fail 'Kafka capture size is outside the console consumer range.'
    count=$((end - first))
    /opt/kafka/bin/kafka-console-consumer.sh --bootstrap-server "$KAFKA_BOOTSTRAP_SERVERS" \
        --topic bank_events --partition 0 --offset "$first" --max-messages "$count" --timeout-ms 30000 \
        --formatter-property print.key=true >"$output" 2>"$output.log"
    [[ "$(wc -l < "$output")" -eq "$count" ]] || fail "Expected $count Kafka lines in $output."
}

read_offset() {
    tail -n 1 "$1" | python3 -c '
import json
import sys

partitions = json.load(sys.stdin)
offset = partitions["bank_events"]["0"]
if set(partitions) != {"bank_events"} or set(partitions["bank_events"]) != {"0"} or type(offset) is not int or offset < 0:
    raise SystemExit("invalid Kafka checkpoint offset")
print(offset)
'
}

capture_checkpoint() {
    local checkpoint=$1 commits batch
    commits=$("${hdfs[@]}" -ls -C "$checkpoint/commits")
    batch=$(awk -F/ '$NF ~ /^[0-9]+$/ {print $NF}' <<< "$commits" | sort -n | tail -n 1)
    [[ "$batch" =~ ^[0-9]+$ ]] || fail "No committed batch in $checkpoint."
    "${hdfs[@]}" -cat "$checkpoint/offsets/$batch" >"$prefix.checkpoint"
    read_offset "$prefix.checkpoint" >"$prefix.offset"
    printf '%s\n' "$batch" >"$prefix.batch"
}

require_ingest_checkpoint() {
    local batch
    read -r batch < "$evidence/ingest.batch"
    [[ "$batch" =~ ^[0-9]+$ ]]
    "${hdfs[@]}" -test -e "$durable/commits/$batch"
    "${hdfs[@]}" -cat "$durable/offsets/$batch" | cmp - "$evidence/ingest.checkpoint"
    "${hdfs[@]}" -cat "$durable/metadata" | cmp - "$evidence/ingest.metadata"
}

arguments=(--bootstrap-servers "$KAFKA_BOOTSTRAP_SERVERS" --topic bank_events --checkpoint "$durable")
case "$mode" in
    ingest)
        start=$(kafka_offset -2)
        end=$(kafka_offset -1)
        (( end > start )) || fail 'Kafka has no retained events for the baseline ingest.'
        ;;
    resume)
        [[ -f "$evidence/ingest.ok" ]] || fail 'Finish ingest before resuming.'
        event_id=$3
        [[ "$event_id" =~ ^[0-9A-HJKMNP-TV-Z]{26}$ ]] || fail 'Supply the known new Bank event ID as a ULID.'
        read -r start < "$evidence/ingest.start"
        read -r previous_end < "$evidence/ingest.offset"
        end=$(kafka_offset -1)
        (( end > previous_end )) || fail 'Kafka end offset did not advance after baseline ingest.'
        require_kafka_interval "$start" "$end"
        require_ingest_checkpoint
        capture_checkpoint "$durable"
        cmp "$prefix.batch" "$evidence/ingest.batch"
        capture_kafka "$previous_end" "$end" "$prefix.kafka.jsonl"
        awk -F '\t' -v event="$event_id" '$1 == event {found = 1} END {exit !found}' "$prefix.kafka.jsonl" ||
            fail 'The known new event is missing from the Kafka interval after the baseline checkpoint.'
        require_kafka_interval "$start" "$end"
        ;;
    replay|export)
        [[ -f "$evidence/resume.ok" ]] || fail 'Finish resume before replay or export.'
        read -r start < "$evidence/ingest.start"
        read -r end < "$evidence/resume.offset"
        require_kafka_interval "$start" "$end"
        if [[ "$mode" == replay ]]; then
            checkpoint="${durable%/*}/replay-$run_id"
            siblings=$("${hdfs[@]}" -ls -C "${checkpoint%/*}")
            awk -F/ -v name="${checkpoint##*/}" '$NF == name {found = 1} END {exit found}' <<< "$siblings" ||
                fail "Replay checkpoint already exists at $checkpoint."
            arguments=(--bootstrap-servers "$KAFKA_BOOTSTRAP_SERVERS" --topic bank_events --checkpoint "$checkpoint")
        else
            [[ -f "$evidence/replay.ok" ]] || fail 'Finish replay before export.'
            read -r snapshot < "$evidence/resume.snapshot"
            [[ "$snapshot" =~ ^[1-9][0-9]*$ ]]
            : "${BRONZE_EXPORT_ROOT:?Set BRONZE_EXPORT_ROOT to the HDFS proof directory}"
            export_path="${BRONZE_EXPORT_ROOT%/}/$run_id"
            arguments=(--snapshot-id "$snapshot" --output "$export_path")
        fi
        ;;
esac

saltation-bronze "${arguments[@]}" >"$prefix.submit.log" 2>&1
application=$(sed -nE 's/.*(application_[0-9]+_[0-9]+).*/\1/p' "$prefix.submit.log" | sort -u)
[[ "$application" =~ ^application_[0-9]+_[0-9]+$ ]]
"${yarn[@]}" application -status "$application" >"$prefix.status.log" 2>&1
grep -Eq 'Final-State[[:space:]]*:[[:space:]]*SUCCEEDED' "$prefix.status.log"
for attempt in {1..15}; do
    if "${yarn[@]}" logs -applicationId "$application" >"$prefix.yarn.log" 2>&1 &&
        grep -Fq 'LogAggregationType: AGGREGATED' "$prefix.yarn.log"; then
        break
    fi
    (( attempt < 15 )) || fail "YARN logs are unavailable for $application."
    sleep 2
done

if [[ "$mode" != export ]]; then
    grep -Fq 'Starting executor ID' "$prefix.yarn.log"
    snapshot=$(sed -nE 's/^BRONZE_SNAPSHOT_ID=([1-9][0-9]*)$/\1/p' "$prefix.yarn.log" | sort -u)
    [[ "$snapshot" =~ ^[1-9][0-9]*$ ]]
    printf '%s\n' "$snapshot" >"$prefix.snapshot"
fi

case "$mode" in
    ingest)
        capture_checkpoint "$durable"
        "${hdfs[@]}" -cat "$durable/metadata" >"$prefix.metadata"
        printf '%s\n' "$start" >"$prefix.start"
        ;;
    resume)
        require_ingest_checkpoint
        capture_checkpoint "$durable"
        [[ "$(cat "$prefix.batch")" -gt "$(cat "$evidence/ingest.batch")" ]]
        [[ "$snapshot" != "$(cat "$evidence/ingest.snapshot")" ]] ||
            fail 'The durable restart produced no new Iceberg snapshot.'
        printf '%s\n' "$event_id" >"$prefix.event"
        ;;
    replay)
        capture_checkpoint "$checkpoint"
        "${hdfs[@]}" -cat "$checkpoint/sources/0/0" >"$prefix.source"
        [[ "$(read_offset "$prefix.source")" == "$start" ]] ||
            fail 'The fresh replay did not start at the earliest Kafka offset.'
        cmp "$prefix.snapshot" "$evidence/resume.snapshot"
        ;;
    export)
        "${hdfs[@]}" -cat "$export_path/part-*" >"$evidence/bronze.jsonl"
        capture_kafka "$start" "$end" "$evidence/kafka.jsonl"
        read -r previous_end < "$evidence/ingest.offset"
        read -r event_id < "$evidence/resume.event"
        awk -F '\t' -v event="$event_id" -v baseline_rows="$((previous_end - start))" '
            NR <= baseline_rows && $1 == event { exit 1 }
        ' "$evidence/kafka.jsonl" || fail 'The restart event was already present in the baseline Kafka interval.'
        ;;
esac

if [[ "$mode" != export ]]; then
    [[ "$(cat "$prefix.offset")" == "$end" ]] ||
        fail "The $mode committed checkpoint does not match Kafka end offset $end."
fi
require_kafka_interval "$start" "$end"
touch "$prefix.ok"
