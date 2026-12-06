# Implementation Plan

## Summary

Phase 1 adds passive Snort 3 capture in the OCI ARM64 bank network namespace. Alloy sends alerts to Loki and sends both alerts and completed connection records to Kafka topic `security_events`. The OCI spike established the routing path. Regular operation still requires sizing, disk containment and recovery proof. Iceberg Bronze ingestion, Silver OCSF mapping, Grafana dashboards and the Windows x86-64 lab belong to follow-up packets.

## Files and components that change

- `infra/compose/security.yml` — Document the merge order `compose.yml`, `classic.yml`, `classic-bank.yml`, `classic-limits.yml`, then `security.yml`. Keep the pinned ARM64 Snort image and its 0.20 vCPU and 256 MiB limits. Enumerate the bank namespace's Ethernet interfaces and fail startup if none exists. Create each spool directory atomically with a unique suffix and permissions allowing Alloy to tail it. Second-resolution timestamps and a container-local PID can repeat. Pin the overlay's Alloy 1.10.1 image by verified digest.
- `infra/security/snort/snort.lua` — Retain passive AFPacket capture, the alert field allowlist and connection metadata emitted at EOF. Verify the pipeline emits only these fields, including after rotation.
- `infra/security/snort/rules/local.rules` — Use the existing port 8080 test marker for acceptance. Remove the port 8088 web probe unless capture in the bank namespace demonstrates a matching packet. Keep all rules alert-only.
- `infra/observability/alloy/config.security.alloy` — Preserve both bank pipelines from `config.alloy`, the rollover glob and the separate connection reader. Keep batched OTLP JSON, LZ4, all-replica acknowledgments and the file-backed sending queue. Drop the per-file filename label before writing Snort alerts to Loki to avoid a new stream per generation.
- `infra/compose/classic-limits.yml` — Proposed sizing values reduce Mongo from 0.40 to 0.20 vCPU and from 3 GiB to 3056 MiB. Mongo runs in every classic phase. With Snort and the connector reservation, the highest phase (existing classic Bronze) moves from 4.10 to 3.90 vCPU and from 22,011,707,392 to 21,994,930,176 bytes. Validate these shared limits with security enabled and disabled before adoption.
- `scripts/ops/check_compose_budget.py` — Extend static classic checks with a second render including security.yml and add Snort to each existing phase in that render. Count the 0.15 vCPU and 128 MiB connector reservation once. Extend runtime classic checking and proposed-driver preflight to recognize the security topology, require its exact inventory and inspect each declared external connector. Keep the 3.90 vCPU and 22,000,000,000 byte caps on both matrices.

## Order of work

1. Obtain owner approval of the packet before implementation. Review security permissions, durable queue handling and the revised budget oracle independently.
2. Apply the overlay fixes and budget changes. Provision and verify the single-partition topic using `ensure-bank-topic.sh kafka:9092 security_events 1` before enabling export.
3. Size on OCI with representative traffic, each supported driver separately and the existing maintenance workload. Record per-container CPU demand, peak memory, host headroom, offered load, ledger correctness and N-8 health in ignored evidence. Apply measured ceilings and repeat acceptance under the limits. Return to the owner if the proposed allocation fails.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Snort generations in snortlogs | OCI operator | Through verified delivery | Retire closed generations after reconciling source records with the destinations and checking open handles | Early removal loses unread tails |
| Tail positions and Kafka queue in alloydata | Alloy | Across restarts | Allow acknowledged batches to drain | Removing shared state can lose batches or replay logs |
| security_events | Kafka | Seven days or 2 GiB per partition | Broker segment expiry | Replay window shortens under load |
| Loki alerts | Loki | 14 days | Existing retention | Older alerts expire |

## Tests and proof

- Run `python3 scripts/ops/check_compose_budget.py static --classic` and `python3 scripts/ops/check_policy_rules.py`. Exercise runtime classic checks with effective cgroups and the actual connector inventory. Verify rejection of an extra service, a missing sensor in the selected security topology and an over-budget limit.
- Send benign traffic and a marked request to bank port 8080 and close the connections. Match the alert SID in Loki and decoded Kafka records, match the connection tuple in Kafka and query the same interval for zero Loki connection records. Confirm both bank log streams still advance.
- Roll alerts, restart Snort twice rapidly and restart Alloy with queued records during an isolated exporter interruption. Reconcile records after recovery, checking for gaps, duplicates and capture drops. Confirm the bank remains healthy.
- Measure combined Saltation disk use including spool, queue, Kafka segments and Loki. Exercise the N-9 alert above 56 GB and prove a bounded spool and queue allocation fits the remaining space below 70 GB before continuous capture. Use a filesystem quota or dedicated bounded volume sized from peak growth and recovery time.
- Run the packet route and its required verification after implementation. Keep raw OCI captures in ignored evidence and follow REVIEW.md when reporting results.

## Risks and mitigations

The Mongo CPU reduction affects every classic workload. Validate backfill and driver throughput as well as sensor drops. Alloy's 2,000 queue slots bound requests, not bytes. Retries expire after 300 seconds and a single broker has one copy. Measure outage tolerance and stop capture before disk exhaustion if delivery stalls. Passive capture still grants network capabilities in the bank namespace. Test dropping NET_ADMIN and retain it only if capture requires it.

## Rollback or recovery

Stop Snort, let Alloy finish reading closed files and drain its queue, then recreate Alloy with the classic file set and base configuration. Restore prior classic limits if sizing regresses. Verify both bank log streams and inventory retained security records before any owner-authorized deletion.

## Open questions

Can the owner accept the proposed shared Mongo ceiling subject to OCI sizing, and what interruption window must the bounded spool support before capture is suspended?
