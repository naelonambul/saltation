# Implementation Plan

## Summary

Complete Milestone 1 on OCI by landing both Snort streams from Kafka in Iceberg and showing live alerts in Grafana. Silver OCSF mapping, one-minute features, Isolation Forest and ONNX scoring, and the Windows VMware lab belong to later packets.

## Files and components that change

- Extend the classic entry point in `pipelines/saltation_pipelines/bronze_yarn.py` with an explicit security ingestion mode. The existing Compose Bronze submit wrapper forwards arguments to this file. Retain the default bank invocation and snapshot export. The CLI, config, session and smoke modules serve the separate Sail/Lakekeeper path.
- Add coverage alongside `pipelines/tests/test_bronze_yarn.py`. Add `infra/observability/grafana/dashboards/security.json` beside `bank.json`; verify the Compose dashboard mount exposes both to the directory provider. Extend the observability policy tests under `scripts/ops/` where needed.

## Order of work

1. Capture representative messages from the pinned Alloy security overlay. Identify how the Loki receiver encodes labels and body for each stream. Build fixtures from sanitized examples, including multiple resources, scopes and records in a single Kafka value.
2. Subscribe to `security_events`. Expand each resourceLogs entry, each nested scopeLogs entry and each logRecords entry. Carry resource and record attribute sets separately. Resolve job, log_type and sensor from their verified locations and reject conflicting values. Preserve the original decoded Snort JSON body string. Validate the per-stream field allowlist before writing. Fail the entire microbatch on malformed records, reporting Kafka coordinates and nested indexes without logging the body.
3. Bootstrap `lake.bronze.raw_security_events` in the classic Hadoop catalog using CREATE IF NOT EXISTS. Store the attributes, resolved labels, raw body, Kafka topic, partition, offset and timestamp, the three nested record indexes, ingest timestamp and content ID. Proposed ID is SHA-256 of a versioned, unambiguously serialized tuple of job, log_type, sensor and exact source body. This identifies a byte-identical retransmission across batches and offsets. Distinct source occurrences with identical identity inputs need an owner decision below.
4. Use the existing warehouse writer lock and AvailableNow/foreachBatch pattern. Start at earliest on first run with failOnDataLoss enabled. Require a security-specific durable HDFS checkpoint separate from the bank checkpoint. Within a batch select the first Kafka position and nested indexes per ID in deterministic order, then insert unseen IDs by Iceberg MERGE. Keep the first committed provenance and ingest time across retries, including a crash after commit but before checkpoint advancement.
5. Run security and bank Bronze sequentially in the existing classic Bronze phase with generator/loadtest idle or in the maintenance window. Use the same single executor, driver and YARN allocations. Bound Kafka offsets per trigger based on representative batch expansion. Check the merged classic, classic-limits and security topology including connector reservation against 3.90 vCPU and 22,000,000,000 bytes. Verify actual CPU, peak memory, host headroom, backlog drain and absence of OOM/restarts on OCI.
6. Provision a distinct dashboard UID with an auto-refreshing logs panel using datasource UID `loki` and LogQL `{job="snort",log_type="alert"}`. Verify both the existing bank dashboard and the new panel through provisioned Grafana.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Security spool, Alloy positions and persistent queue | Sensor operator | Through drain and reconciliation within disk budget | Existing retention after verified delivery | Unread records or queued retries lost |
| Kafka batches | Kafka operator | Existing topic replay window | Broker expiry | Expired offsets prevent recovery |
| Iceberg history and security checkpoint | Bronze operator | Durable across runs | Owner-approved retirement | Loss of history or resume position |
| Isolated fixtures, manifests and snapshot IDs | Verification operator | Through review | Remove task-owned fixtures after acceptance | Premature cleanup invalidates comparison |

## Tests and proof

- Cover mixed and multi-record envelopes, exact body preservation, both attribute levels, sibling coordinates, invalid JSON, unexpected fields and a malformed sibling. Verify batch failure before commit. Exercise within-batch repeats, cross-offset repeats, checkpoint resume and replay from an isolated fresh checkpoint against the same table. Compare IDs, first provenance and immutable rows at pinned snapshots.
- Run existing pipeline tests, `ops-observability` checks and classic static/runtime budget checks. Exercise the panel with a fresh known alert, verify its body and labels, and query Loki for conn records expecting zero.
- In an isolated OCI run, generate distinguishable benign alert markers and completed connections before, during and after each fault. Record the time window, Kafka partition boundaries and a source manifest of closed spool files, line positions, exact bodies, stream and expected IDs. Retain rolled files. Stop Kafka within the configured queue capacity and retry horizon, continue generating and force a real spool rollover. Restart Alloy with its persistent positions and nonempty queue, restore Kafka, then wait for closed files and queue to drain. Record queue depth, failed exports and spool sizes across transitions.
- Independently enumerate every Kafka record in the bounded offset range, unpack every OTLP sibling, query all Loki alert pages over the run window, then read the committed Bronze snapshot after catch-up. Compare per-ID multiplicities against source occurrences for each stream. List missing, unexpected and repeated IDs per destination, including their coordinates. Require complete alert coverage in Loki, both streams in Kafka and exactly one Bronze row per expected ID with matching body and valid Kafka provenance. Investigate every transport duplicate and distinguish it from a repeated source line. Repeat Bronze from its checkpoint and verify identical rows. Counts alone cannot prove coverage.

## Risks and mitigations

The 300-second exporter retry horizon, bounded disk queue and spool retention limit outage tolerance. Record the exercised duration and backlog. A retention gap or a parse failure must surface before declaring recovery. Have an independent reviewer examine identity semantics, allowlists, checkpoint isolation and the reconciliation evidence before acceptance.

## Rollback or recovery

Stop security submissions and withdraw the security dashboard if needed. Resume bank Bronze with its original arguments and checkpoint. Preserve the security checkpoint, table snapshots, source files and queue. Correct a failed decoder and resume from the same checkpoint. If Kafka retention overtook it, inventory missing offsets against retained source before proposing an owner-approved replay.

## Open questions

- May Bronze collapse two genuine occurrences with identical labels and byte-identical bodies? If occurrence multiplicity is required, agree on a stable source occurrence identifier before implementing the merge.
- What outage duration and catch-up deadline must the OCI proof support within the existing spool, queue and Kafka retention budgets?
