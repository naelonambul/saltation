# Implementation Plan

## Summary

Milestone 2 derives two normalized Iceberg tables and one offline feature table from `lake.bronze.raw_security_events` in the classic Hadoop catalog. Milestone 3 owns the application-auth join for `failed_login_ratio`, Isolation Forest training, Python versus Rust/ONNX parity, real-time inference and FDS–IDS correlation.

## Files and components that change

For implementation, add a Silver batch transform under `pipelines/saltation_pipelines/` and fixtures under `pipelines/tests/`. Dispatch an explicit Silver mode from the existing classic entry point in `bronze_yarn.py`. Package the transform alongside that entry point and use `infra/hadoop/spark-submit-bronze.sh` with its existing lake warehouse and YARN settings. Preserve the default bank and security Bronze invocations.

## Order of work

1. Acquire the existing warehouse writer lock after Bronze finishes. Pin a Bronze snapshot and process a bounded UTC observation interval aligned to whole minutes. Record the snapshot and bounds for replay. Validate the entire slice before writing.
2. Route by `log_type` into `lake.silver.security_alerts` and `lake.silver.security_connections`. Each normalized row retains its Bronze `content_id`, sensor, typed endpoints, protocol, service, raw timestamp, UTC `event_time` and `observed_time` copied from the first committed Bronze `ingest_ts`. Resolve the original body and Kafka coordinates by content ID. Map alert source/destination, gid, sid, revision, action and message from the alert allowlist. Map connection originator/responder, uid, state, duration in seconds and directional byte counts from the EOF record. Treat dotted endpoint names as literal JSON keys.
3. Decode conn `ts` as Unix seconds with fractional precision where present. An EOF record can carry a timestamp minutes before observation. The alert fixture omits year and offset; resolve alert timestamps in UTC within a 24-hour maximum delivery delay relative to observation, including across New Year. Fail ambiguous or invalid records with content ID and field name. Keep Bronze available for replay.
4. Build `lake.silver.security_features_1m` with one row per active (sensor, source host, window_start). Use alert source and conn originator as source host. Bucket both streams by observed_time into half-open UTC minutes [window_start, window_end). Aggregate a union of typed contributions so multiple alerts cannot multiply a flow. Reject missing grouping keys.
5. Define `connection_count_1m` as the count of completed connections observed in the minute, one per Bronze conn identity emitted at EOF. Count alert rows and distinct non-null alert SIDs. Across completed flows compute distinct responder ports and hosts, directional byte sums, mean and maximum duration, and `failed_conn_ratio` (share of flows with `conn_state` in `S0`, `REJ`, `RSTO`). Use zero for empty counts, empty byte sums and zero-flow ratio, null for empty duration statistics. Reject missing or invalid required counters on a flow.
6. Persist window_end and max_observed_time over all contributors. Set feature_ready_time to the later of window_end and max_observed_time for simulated offline availability. For an as-of cutoff admit only rows with feature_ready_time at or before the cutoff from the designated snapshot. Track actual batch publication separately with output snapshot commit metadata when evaluation requires availability in the deployed pipeline.
7. Merge normalized rows by content_id. Compute complete grouped values from the pinned Bronze slice and replace values by feature key on merge. Never add deltas to existing sums. Publish the three output snapshot IDs with the input snapshot and bounds only after all writes and reconciliation succeed. Readers use the last completed manifest. Serialize retries and reprocess against the same input after partial failure. Advance successive runs in Bronze snapshot order and include every minute touched by newly committed rows, rereading the full minute even if it was published earlier.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Silver tables, referenced Bronze and Silver snapshots, publication manifests | Pipeline operator | Through replay and downstream evaluation | Retire after consumers release references | Expiry breaks reproducibility |
| Isolated fixture warehouse and sizing evidence | Verification operator | Through independent review | Remove task-owned fixtures after acceptance | Early cleanup loses reconciliation evidence |

## Tests and proof

- Extend the Bronze mixed-stream fixtures with two sensors sharing a source host, repeated SIDs and destinations, alert-only and conn-only minutes, fractional durations and observations exactly on a boundary. Independently enumerate expected content IDs and feature values per key. Verify every ID maps to exactly one normalized row and reconcile each minute to its contributor IDs.
- Include a flow with event_time before a split and observed_time after it. Assert zero contribution before the split and exactly one in its observation minute. Check availability immediately before and at window_end, year rollover, ambiguous alert dates, missing counters and unavailable packet sums.
- In isolated classic Iceberg tables, replay the same snapshot twice, interrupt between table commits, then resume. Compare complete logical rows and the last published manifest during interruption. Add a later Bronze snapshot touching an existing minute and compare the repaired aggregate to a clean rebuild.
- Run the classic budget check and exercise sequential bank Bronze, security Bronze and Silver on OCI during the maintenance window or with generator/loadtest idle. Retain one executor, one executor core, 768 MiB each for driver and executor and the existing overhead. Verify merged limits including connector reservation fit 3.90 vCPU and 22 GB. Record runtime, backlog drained, per-container CPU and peak memory, host headroom and any restarts before acceptance.

## Risks and mitigations

Large backfills and high-cardinality distinct counts can exceed the batch slot. Size intervals from representative OCI runs and split backfills at minute boundaries. Require independent review of timestamp resolution, nullable packet features, publication consistency and replay evidence before acceptance.

## Rollback or recovery

Stop Silver submissions and point consumers to the previous completed manifest. Preserve Bronze, its checkpoint and all referenced snapshots. Resume from the failed interval and reconcile before publishing. If a required snapshot has expired, document the gap and obtain an owner decision on rebuilding from retained input.

## Open questions

Resolved by owner: UTC sensor timezone with 24-hour maximum delivery delay, `(sensor, source_host, window_start)` feature grain with standard lightweight flow features including `failed_conn_ratio` (omitting unavailable packet sums and duration-split buckets), and 7-day snapshot retention matching Kafka retention within the OCI block volume budget.
