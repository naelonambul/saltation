# Active documentation refresh

## Scope and order of work

Owner approval precedes publication of the active documentation. Use PR #135 (`64ebd3c`) as the implementation reference.

1. Apply the packet specification to root `spec.md`. Replace stale deployment wording in place and retain N-7 scheduling and headroom requirements.
2. Update the same architecture and usage sections in `README.md` and `README.ko.md`. Show Classic Spark on YARN with HDFS Iceberg as the default. Replace Sail/pysail pipeline and pyiceberg/RustFS ML instructions with the PySpark DataFrame bank/security Bronze and one-minute security Silver jobs and both RandomForestClassifier ONNX bundles. Identify the pure-Rust scorer and advisory FDS-IDS correlation crate.
3. In both READMEs and `docs/oci-classic-rollout.md`, distinguish the optional Rust Compose stack (`infra/compose/rust-platform.yml`) from Classic. Document passive Snort configuration and local rules, Alloy v1.10.1 routing of alerts to Loki without the filename label and Kafka security_events, Kafka-only connection records and the Grafana security dashboard. Align rollout instructions with Classic one-off ml (0.40 vCPU / 1 GiB), mongo (0.20 vCPU / 3056m) and snort (0.20 vCPU / 256m).
4. Update `docs/architecture/classic-deployment.md` only where its topology or commands need correction. Preserve historical reports, including stage8, stage11 and downstream-stack-spike reports. Exclude measured Oracle DB performance figures.

## Byte budgets and acceptance

Replace superseded passages in place. Count UTF-8 bytes with `wc -c` after editing, including the Korean translation. Enforce the existing limits in `scripts/text-policy.json`:

- README.md <= 35851
- README.ko.md <= 36834
- docs/oci-classic-rollout.md <= 12277
- docs/architecture/classic-deployment.md <= 3682
- spec.md <= 89552
- active_max_bytes <= 376702

Check both README examples against Compose filenames and job entry points at the reference commit. Trace each Snort stream through Alloy to its documented destinations and compare the three ceilings with Compose. Check the diff for historical report edits and run `python3 scripts/repo.py lint` against the existing policy. Recovery consists of reverting the affected documentation hunks.
