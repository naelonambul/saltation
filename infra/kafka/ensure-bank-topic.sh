#!/usr/bin/env bash
set -euo pipefail

bootstrap="${1:?Kafka bootstrap servers}"
topic="${2:-bank_events}"
replication="${3:-1}"
[[ "$topic" =~ ^[a-zA-Z0-9._-]{1,249}$ && "$topic" != . && "$topic" != .. ]]
case "$replication" in
    1) min_isr=1 ;;
    3) min_isr=2 ;;
    *) echo 'supported replication factors are 1 and 3' >&2; exit 2 ;;
esac

retention_ms=604800000
retention_bytes=2147483648
topics=(/opt/kafka/bin/kafka-topics.sh --bootstrap-server "$bootstrap")
"${topics[@]}" --create --if-not-exists --topic "$topic" --partitions 1 --replication-factor "$replication" \
    --config "min.insync.replicas=$min_isr" --config "retention.ms=$retention_ms" \
    --config "retention.bytes=$retention_bytes"
description=$("${topics[@]}" --describe --topic "$topic")
printf '%s\n' "$description"
grep -Eq "PartitionCount:[[:space:]]+1[[:space:]]+ReplicationFactor:[[:space:]]+$replication([[:space:]]|$)" <<<"$description"
for config in "min.insync.replicas=$min_isr" "retention.ms=$retention_ms" "retention.bytes=$retention_bytes"; do
    grep -Fq "$config" <<<"$description"
done
