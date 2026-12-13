classic_e2e() {
  local evidence offset first_offset final_offset first_snapshot final_snapshot replay_snapshot
  evidence=$(mktemp -d "$root/.evidence/benchmarks/oci-classic-rollout/e2e.XXXXXX")
  printf 'OCI Classic E2E evidence: %s\n' "$evidence"
  "${compose[@]}" up -d --wait --wait-timeout 300 kafka
  "${compose[@]}" exec -T kafka bash /opt/saltation/ensure-bank-topic.sh kafka:9092
  ensure_web_image
  generator_stage6
  "${compose[@]}" up -d --no-build --wait --wait-timeout 300 web alloy loki prometheus grafana
  classic_await_empty
  "${compose[@]}" build namenode
  "${compose[@]}" up -d --no-build --wait --wait-timeout 300 namenode datanode resourcemanager nodemanager
  classic_storage_ready
  first_snapshot=$(classic_spark "$evidence/first")
  [[ "$first_snapshot" =~ ^[0-9]+$ ]]
  first_offset=$(classic_checkpoint "$evidence/first" 0)

  "${compose[@]}" stop kafka
  [[ "$(classic_outbox)" == 0 ]]
  [[ "$(classic_rejected_login)" == 401 ]]
  [[ "$(classic_outbox)" -ge 1 ]]
  "${compose[@]}" up -d --no-build --wait --wait-timeout 180 kafka
  classic_await_empty

  final_snapshot=$(classic_spark "$evidence/final")
  [[ "$final_snapshot" =~ ^[0-9]+$ && "$final_snapshot" != "$first_snapshot" ]]
  final_offset=$(classic_checkpoint "$evidence/final" 1)
  [[ "$final_offset" -gt "$first_offset" ]]
  [[ "$(classic_checkpoint "$evidence/resumed-base" 0)" == "$first_offset" ]]

  replay_snapshot=$(classic_spark "$evidence/replay" --bootstrap-servers kafka:9092 \
    --topic bank_events --checkpoint hdfs://namenode:8020/saltation/checkpoints/replay)
  [[ "$replay_snapshot" == "$final_snapshot" ]]

  classic_spark "$evidence/export" --snapshot-id "$final_snapshot" \
    --output hdfs://namenode:8020/saltation/proof/export >/dev/null
  "${compose[@]}" exec -T namenode /opt/hadoop/bin/hdfs dfs -cat '/saltation/proof/export/part-*' \
    >"$evidence/bronze.jsonl"
  "${compose[@]}" exec -T mongo mongosh --quiet -u bank -p "$MONGO_BANK_PASSWORD" \
    --authenticationDatabase bank_logs --eval \
    'db.getSiblingDB("bank_logs").events.find().forEach(row => print(EJSON.stringify(row, {relaxed: true})))' \
    >"$evidence/mongo.jsonl"
  offset=$(classic_kafka get-offsets --topic bank_events --time -1 | awk -F: '$1 == "bank_events" && $2 == 0 {print $3}')
  [[ "$offset" == "$final_offset" ]]
  classic_kafka console-consumer --topic bank_events --partition 0 --offset earliest \
    --max-messages "$offset" --timeout-ms 30000 --formatter-property print.key=true >"$evidence/kafka.jsonl"
  python3 "$root/scripts/dev/reconcile-bronze.py" "$evidence" | tee "$evidence/reconciliation.json"
}

classic_rejected_login() {
  docker run --rm --label "com.docker.compose.project=$project" --label com.docker.compose.oneoff=True \
    --network "${project}_edge" curlimages/curl:8.15.0 -sS -w '%{http_code}' -o /dev/null \
    -H 'content-type: application/json' -d '{"phone":"01800000000","password":"e2e-invalid"}' \
    http://bank:8080/v2.0/ext/auth/login
}

classic_kafka() {
  local tool="$1"
  shift
  "${compose[@]}" exec -T kafka "/opt/kafka/bin/kafka-$tool.sh" --bootstrap-server kafka:9092 "$@"
}

classic_outbox() {
  "${compose[@]}" exec -T -e ORACLE_SID=ORCLCDB oracle sqlplus -s / as sysdba <<'SQL' | awk 'NF {print $1}'
WHENEVER SQLERROR EXIT FAILURE
SET PAGESIZE 0 FEEDBACK OFF HEADING OFF
ALTER SESSION SET CONTAINER=ORCLPDB1;
SELECT COUNT(*) FROM saltation.outbox;
EXIT
SQL
}

classic_await_empty() {
  local attempt
  for attempt in {1..90}; do
    if [[ "$(classic_outbox)" == 0 ]]; then return; fi
    sleep 2
  done
  echo 'outbox did not drain in time' >&2
  return 1
}

classic_spark() {
  local log="$1" application attempt
  shift
  "${compose[@]}" --profile bronze run --rm -T bronze "$@" >"$log.submit.log" 2>&1 || return
  application=$(sed -nE 's/.*(application_[0-9]+_[0-9]+).*/\1/p' "$log.submit.log" | sort -u)
  [[ "$application" =~ ^application_[0-9]+_[0-9]+$ ]] || return
  "${compose[@]}" exec -T resourcemanager /opt/hadoop/bin/yarn application -status "$application" \
    >"$log.status.log" 2>&1 || return
  grep -Eq 'Final-State[[:space:]]*:[[:space:]]*SUCCEEDED' "$log.status.log" || return
  for attempt in {1..15}; do
    if "${compose[@]}" exec -T resourcemanager /opt/hadoop/bin/yarn logs -applicationId "$application" \
        >"$log.yarn.log" 2>&1 && grep -Fq 'LogAggregationType: AGGREGATED' "$log.yarn.log"; then
      break
    fi
    if ((attempt == 15)); then return 1; fi
    sleep 2
  done
  if [[ "${1:-}" != --snapshot-id ]]; then
    grep -Fq 'Starting executor ID' "$log.yarn.log" || return
    sed -nE 's/^BRONZE_SNAPSHOT_ID=([0-9]+)$/\1/p' "$log.yarn.log"
  fi
}

classic_checkpoint() {
  local log="$1" batch="$2" checkpoint=/saltation/checkpoints/bronze
  "${compose[@]}" exec -T namenode /opt/hadoop/bin/hdfs dfs -test -e "$checkpoint/commits/$batch" || return
  "${compose[@]}" exec -T namenode /opt/hadoop/bin/hdfs dfs -cat "$checkpoint/offsets/$batch" \
    >"$log.checkpoint" || return
  tail -n 1 "$log.checkpoint" | python3 -c '
import json, sys
offset = json.load(sys.stdin)["bank_events"]["0"]
if type(offset) is not int or offset <= 0:
    raise SystemExit("invalid committed Kafka offset")
print(offset)
'
}


classic_storage_ready() {
  local attempt
  for attempt in {1..30}; do
    if "${compose[@]}" exec -T namenode /opt/hadoop/bin/hdfs dfsadmin -report 2>/dev/null | grep -F 'Live datanodes (1)' &&
       "${compose[@]}" exec -T resourcemanager /opt/hadoop/bin/yarn node -list 2>/dev/null | grep -F 'Total Nodes:1'; then
      return
    fi
    sleep 2
  done
  return 1
}
