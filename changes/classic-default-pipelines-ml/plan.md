# Implementation Plan

## Summary

Make Spark on YARN the execution path for bank and security jobs. Spark owns the Hadoop Iceberg catalog `lake` on HDFS. Offline ML consumes immutable Parquet exports through Arrow and publishes verified ONNX artifacts. Keep Kafka, Alloy and Snort ingestion intact. Dedicated Platform jobs belong to a later change once Iggy, Sail, Lakekeeper and RustFS are connected.

## Files and components that change

| Component | Planned change |
|---|---|
| Pipeline CLI and config | Register `saltation-pipelines` in `pipelines/pyproject.toml`, keep module invocation, and replace the credential parser with job-specific arguments. |
| Pipeline runtime | Reuse `bronze_yarn.py` and `silver_security.py`. Replace Sail startup and Lakekeeper HTTP in `session.py` with ordinary Spark session lifecycle and Iceberg metadata queries. Port the bank transforms in `smoke.py` to Classic using PySpark DataFrame API (`withColumn`/`filter`/`groupBy`/`agg`, Pandas-like chaining) instead of raw SQL strings, reserving SQL only for Iceberg DDL/MERGE/time-travel. |
| ML CLI and config | Preserve `saltation-ml`, module invocation and existing `ids-baseline` arguments. Add an explicit bank `fds-baseline` command accepting a snapshot directory, model version, seed and output directory. |
| ML runtime | Replace the REST scan in `smoke.py` with Arrow Parquet reads. Replace SigV4 and S3 object publication in `archive.py` with versioned local artifact publication. Keep IDS feature, time-split and evaluation logic in its existing modules. |
| Packaging and tests | Update both package test suites, project metadata, frozen locks and package Dockerfiles as needed. Remove pysail, the Spark Connect client and ML's PyIceberg dependency. Keep both import-linter contracts, including the ML prohibitions on pipeline, Spark and operational imports. |

## Order of work

1. Expose `bank-bronze`, `security-bronze`, `security-silver` and `bank-snapshot-export` through the existing Classic job functions. Preserve the standalone spark-submit script, sibling Silver import, current flags, default bank mode, HDFS checkpoints, writer lock, snapshot-ID output and existing pinned Bronze JSON Lines export. The Classic overlay mounts just those two scripts. Keep that execution path self-contained. Inherit the cluster's Spark 4.1.3 runtime, Iceberg extensions, Kafka jars and HDFS warehouse settings. Keep the mounted scripts Python 3.10-compatible and the package CI environment Python 3.14-compatible.
2. Add a bank transform command taking a Bronze snapshot ID. Read the exact version of `lake.bronze.raw_bank_events`, deduplicate by event ID, derive KST business date and publish Silver events, daily Gold counts by date/channel and the existing ordered bank features and binary smoke label under `lake.ai_ready`. Derive each result from the specified input, including when replaying an older snapshot. Under the writer lock, capture committed table snapshot IDs from Iceberg metadata and verify row counts and feature snapshot parentage before reporting success.
3. Extend the bank export command with an explicit feature-Parquet selection. Read the named feature snapshot with time travel, write into a fresh staging directory, reconcile the exported schema and count, and publish the completed directory with a manifest recording source table, snapshot ID, part names and hashes. Reject collisions. Use the same bytes for HDFS delivery or local consumption after `hdfs dfs -get`. Keep the existing security feature export format accepted by IDS.
4. Load the selected local export with PyArrow, including Spark multipart output. Use the same HDFS-to-local copy path for IDS and bank jobs so ML needs neither a JVM nor catalog credentials. Validate the bank manifest, source identity, part hashes, schema, finite features and both label classes. Preserve seeded sklearn training, feature order and ONNX Runtime probability parity. Report the heuristic-label result as pipeline verification. Preserve IDS held-out temporal evaluation, label handling and snapshot/fixture identity.
5. Stage bank model bytes, input provenance, metrics and checksums together. Publish a complete immutable version with a no-replace operation, accept an identical retry and reject conflicting contents. Advance any latest pointer only after verification succeeds. Preserve existing IDS publication behavior.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Iceberg tables, snapshots and streaming checkpoints | Classic operator | Existing warehouse and replay policy | Operator-managed retention | Removal can break replay and pinned exports |
| Parquet export and model version | Export or training operator | Through reproducibility and evaluation period | Explicit retirement of the version | Losing source bytes prevents independent verification |
| Unpublished staging directories and local test fixtures | Creating run | Through publication or failure diagnosis | Remove only run-owned temporary paths | Shared paths may belong to another writer |

## Tests and proof

- Run `pipelines-lint`, `pipelines-test`, `ml-lint` and `ml-test` through the existing checks.json registrations. Their Docker wrappers use frozen uv sync, Ruff, import-linter and pytest. Exercise console and module dispatch with all Platform environment variables absent. Keep Bronze and security Silver regression coverage. Replace credential, REST and signing tests with pinned-snapshot, artifact integrity, conflicting-writer, interrupted-publication and identical-retry cases.
- The Python CI image has no configured YARN cluster. Keep dispatch, argument, SQL and publication tests runnable there. Separately exercise the actual Classic spark-submit path against an isolated warehouse/checkpoint, reconcile known Silver rows and Gold totals, advance the source and re-export the earlier snapshot. Copy its Parquet directory to local storage and verify the bank model with ONNX Runtime. Exercise IDS with its existing pinned security fixture and temporal cutoff.
- Retain `compose-config` and `ops-policy-rules` as registered. Compose config renders the base file with local/tools profiles. It does not exercise either package. Check the Classic mounted-script route and the package Dockerfile entry points separately. Request independent review of CLI compatibility, snapshot consistency and publication races before implementation completion.

## Risks and mitigations

The Platform overlay overrides both package entry points with RustFS credential checks and module invocations. Its batch profiles depend on Lakekeeper and RustFS. Their historical smoke invocation will cease to work when the packages switch. The ops budget checker and its tests also model those profiles and dependencies. Leave those profiles deferred and disclose the runtime gap. A passing Compose render cannot establish Platform support. The existing packet title still promises Platform compatibility and needs owner reconciliation before implementation.

## Rollback or recovery

Restore the previous package images, package sources and matching lockfiles together. Keep existing checkpoints, warehouse data and published artifacts. After an interrupted export or training run, inspect staging and retry from the recorded source snapshot into a fresh destination. Verify a completed version before reusing it.

## Open questions

Resolved by owner: defer `infra/compose/platform.yml` retirement to the future dedicated Rust-stack packet (keeping `write_scope` strictly `pipelines/**` and `ml/**`), and express bank/security transformations using PySpark DataFrame API (Pandas-like style) rather than raw SQL strings.
