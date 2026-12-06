# Implementation Plan

## Summary

The Classic stack collects passive Snort 3 telemetry, derives one-minute IDS features and scores frozen exports offline. The Rust library correlates IDS scores with FDS evidence for an advisory verdict.

## Files and components that change

1. In `infra/`, Snort captures traffic in the bank network namespace. Alloy sends alerts to Loki for the Grafana security dashboard and sends both alerts and completed connections to Kafka on `security_events`.
2. In `pipelines/`, Spark on YARN ingests Kafka records into Iceberg Bronze on HDFS. Silver normalizes alerts and connections and aggregates one-minute features.
3. The pipeline and ML entry points, Compose overlays, budget checks in `scripts/ops/` and `docs/dev-host.md` make Classic the default. The optional platform overlay moves to `rust-platform.yml`.
4. In `ml/`, the offline baseline trains a RandomForestClassifier on a frozen Parquet export, evaluates held-out windows and publishes an ONNX bundle. In `bank/crates/saltation-ids/`, a pure-Rust TreeEnsembleClassifier scorer reads the bundle and exposes predictions for FDS–IDS correlation.

## Order of work

Establish collection and Bronze ingestion, derive Silver features, wire the Classic execution paths, then validate the exported classifier and Rust scoring together.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Snort spool and Alloy queue | Stack operator | Through delivery | Confirm downstream receipt before cleanup | Lost telemetry |
| Iceberg data and checkpoints | Lake operator | Across batch runs | Coordinated table and checkpoint retirement | Lost history or replay |
| Frozen exports and model bundles | Model operator | Through evaluation and replay | Retire the corresponding model version | Lost reproducibility |

## Tests and proof

Pipeline tests exercise Bronze ingestion and Silver aggregation. ML tests cover held-out evaluation and ONNX parity. Shared fixtures exercise Rust labels, probabilities and ties. Rust correlation tests cover advisory decisions. Compose budget tests cover the renamed overlay and Classic ML profile.

## Risks and mitigations

Spool growth requires host capacity monitoring. Keep model inputs tied to a frozen export and compare Rust results with exporter fixtures to detect feature or probability drift.

## Rollback or recovery

Stop the security collectors and batch jobs before reverting their configuration. Preserve Kafka data, checkpoints, Iceberg tables and model bundles for recovery. Restore the matching overlay filename and callers together.

## Open questions

Production sizing and recovery on the target host still require operational evidence.
