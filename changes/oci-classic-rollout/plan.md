# Implementation Plan

## Summary

Deploy the approved downstream stack on OCI ARM64 through Docker Compose. Keep MongoDB operational log delivery active while the Rust relay also publishes the same event envelope to Kafka. Prove Kafka-to-Bronze recovery and Iceberg snapshot readback with Spark on YARN. Apply CPU and memory ceilings after representative OCI measurements. The x86 rollout and retirement of MongoDB log delivery each require a later change.

Use the merged Rust transfer driver for OCI load qualification and the approved Rust generator image for fresh OCI generator runs. The generator acceptance workload is 20,000 customers over nine consecutive business days with declared scenario quotas. The 365-day backfill and 24-hour live run remain the extended generator milestone.

## Files and components that change

- `infra/compose/`, `infra/hadoop/` and `infra/kafka/` define pinned ARM64 artifacts, service topology, isolated test profiles, data paths, health checks, and YARN scheduler allocations.
- `bank/src/`, `bank/tests/` implement and verify phase 1 dual-sink delivery. `bank/Cargo.toml` and `bank/Cargo.lock` declare and pin the Kafka client. `bank/Dockerfile` provides its build dependencies for the OCI image.
- `pipelines/` implements Spark on YARN ingestion, durable HDFS checkpointing, Bronze replay deduplication, and published snapshot readback.
- `scripts/dev/`, `scripts/ops/check_compose_budget.py`, its tests, `checks.json` and `docs/oci-classic-rollout.md` provide acceptance commands, budget enforcement, and rollout instructions.
- `loadtest/src/main.rs`, `loadtest/src/host/` and `loadtest/README.md` add an opt-in qualification path for isolated Classic on OCI. The existing loopback qualification and exploratory Compose driver contracts remain supported.
- `generator/tests/oci-default-qualification.sh` and its evidence helper add an explicit Classic target to the existing OCI generator qualification harness.

## Order of work

1. Pin the Kafka and Spark native ARM64 images, Hadoop ARM64 distribution and Iceberg runtime in `infra/compose/`, `infra/hadoop/` and `infra/kafka/`. Start an isolated Compose project and verify one live HDFS DataNode, one registered YARN NodeManager and successful Kafka produce/consume. Use native Compose, Hadoop YARN and Kafka CLI reports. Include a three-node integration profile to verify Kafka quorum membership, HDFS block replication and YARN NodeManager registration under the OCI host budget.
2. Add the Kafka publishing leg to the relay under `bank/src/` and register failure coverage in `bank/tests/`. Run `cargo test --manifest-path bank/Cargo.toml --locked --lib`, build the bank runtime image on ARM64, and run the repository Oracle integration check for delivery acknowledgement, one-sink failure, retry, and Oracle row deletion only after both sinks acknowledge.
3. Implement Bronze ingestion and snapshot readback under `pipelines/`. Run Spark on YARN in cluster mode from the OCI test stack. Accept only completed YARN applications with driver and executor evidence. Prove HDFS checkpoint resume, duplicate input and replay idempotence, and raw event content through exact Iceberg snapshot readback.
4. Add an OCI acceptance entry point under `scripts/dev/` and route it through `checks.json` where environments permit. Drive the bank from a known synthetic fixture, fail and restart one sink, then reconcile every canonical event ID and payload across MongoDB, Kafka and Bronze. Include the existing ledger correctness checks.
5. Measure representative OCI load and batch combinations, with observability and the edge running. Set Compose CPU and memory ceilings in `infra/compose/` only after the measurements. Run `python3 scripts/ops/check_compose_budget.py static` and its `runtime` subcommand for supported profiles. Rerun the OCI workload under the derived settings with the merged `loadtest/` Rust driver and capture dispatch, N-5 ledger reconciliation and N-8 stability. Add a Classic option to the existing Rust generator qualification harness so it starts a dedicated Kafka broker, checks the resolved topic and effective Classic budget, and verifies the nine-day workload with the same acceptance checks as the base path. Exercise both resolved Compose paths in preflight before launching the Classic qualification. Run the transfer driver, generator and Spark batch at separate times. Document results, placement and acceptance in `docs/oci-classic-rollout.md`. Record raw OCI measurements in ignored evidence and follow `REVIEW.md` for Oracle results.
6. Add an explicit Classic mode to the Rust qualification command. Reuse the existing fixed scenarios, per-attempt Oracle verifier and lifecycle monitor. Bind each private Bank, metrics and Oracle endpoint to the inspected container, listener and expected Compose network, using inspect-proven identities throughout the run. Require a private Kafka service and the explicitly named active edge connector in the monitored inventory. Reject published test ports, wrong or changed target identities, unknown inventory and gaps in lifecycle evidence. Run the native driver on OCI as the host operator in its own cgroup using the Classic driver CPU and memory limits. Capture the effective driver quotas and combine them with the effective project and connector budgets. Keep the Docker socket and the read-only Oracle account on the host. For the isolated synthetic fixture, prepare the simulated business date and advance it through daily close after dispatch and drain while lifecycle monitoring stays active. Apply the same ledger, workload and stability acceptance rules as the existing qualifier. Run `scripts/dev/ci-loadtest.sh test` with one Cargo job, including private endpoint and inventory regression cases, then run the full fixed OCI qualification with no published test ports.
7. Run `python3 scripts/repo.py verify --change oci-classic-rollout --full` and review the candidate against `REVIEW.md` before the PR.

## Expected byproducts and cleanup

Retain validation and resource captures in `.evidence/benchmarks/oci-classic-rollout/` and the evidence directories emitted by repository verification. Use a unique OCI Compose project, synthetic input and task-owned storage, with no published test ports. Record exact project names and paths before cleanup. After capturing evidence and verifying ownership, remove stopped test containers, project networks, and disposable data. Preserve existing CI volumes, shared runtime data, and required backups. For the Classic transfer proof, record the operator process and cgroup identity and the synthetic clock controls in private evidence. End the transient cgroup after the operator exits and preserve its quota and lifecycle captures.

## Tests and proof

- Verify native ARM64 artifacts, Kafka KRaft delivery, HDFS data and checkpoint persistence, Spark driver and executor placement in YARN, and exact Iceberg snapshot readback.
- Compare the complete MongoDB, Kafka and Bronze event ID sets and canonical payload hashes. Reject missing, extra, altered or duplicate Bronze events.
- Prove restart from the durable checkpoint and successful replay by event ID. Prove existing outbox delivery remains recoverable if either sink fails.
- Confirm supported workload combinations and ledger checks meet the baseline on OCI with the applied Compose ceilings. Keep `generator` and `loadtest` idle when running on-demand Spark outside the maintenance window.

## Risks and mitigations

Run a single-node integration smoke first to catch native library and scheduler incompatibilities. Use the three-node integration profile for replication and controlled single-container failure. Derive the regular-operation topology from OCI sizing results. Exercise durable offset recovery and design Kafka retention around the measured replay window. Preserve the existing operational log contract during dual-sink deployment.

## Rollback or recovery

Stop and detach the isolated downstream project if tests fail. During rollout keep the prior ingestion path and its history available for rollback. Recover undelivered Oracle outbox rows through the supported relay mode and reconcile already published Kafka records before retrying the downstream transition.

## Open questions

Confirm the operational Iceberg catalog and the topology after compatibility and sizing tests. Choose the Kafka retention and YARN scheduler allocations from recovery and workload measurements. Establish whether an existing Oracle dump can seed the acceptance fixture and validate its provenance and schema compatibility before restoring it into an isolated database.
