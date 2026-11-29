# Stage 11 OCI three-node E2E and Bronze reconciliation

On 2026-11-29, two OCI ARM64 Docker Compose runs verified Saltation revision `9c150a0`. The first followed a Bank event through ML artifact publication. The second checked every event from a fresh workload after Bronze ingestion settled.

## Topology

| Component | Test configuration |
| --- | --- |
| Banking and observability | One each of Oracle, MongoDB, Bank, Web, Alloy, Loki, Prometheus, and Grafana |
| Streaming | Three Iggy 0.9.0 VSR replicas and one Iggy Connect Iceberg sink |
| Lakehouse | Three RustFS 1.0.7 nodes, one catalog PostgreSQL instance, and one Lakekeeper 0.15.1 instance |
| Batch | One Pipelines container with three Sail 0.7.3 workers in `local-cluster` mode, followed by one ML container |

The 17 long-running services used 3.58 vCPU of configured limits with the existing edge connector included. The resource preflight combined the observed cgroup limits of running services with the planned job limits. It reached 3.98 vCPU and 16,251,879,424 bytes for Pipelines and ML. Catalog migration ran once and exited successfully. Generator, Loadtest, Pipelines, and ML ran in sequence. RustFS used two distinct host block devices for its data paths. Sail workers ran in one process on the OCI VM.

## End-to-end run

- Generator completed 180 synthetic transfers with zero reported errors. Loadtest completed its exploratory smoke run.
- Each Iggy replica reported 4,824 messages. The Bank marker event appeared in `bronze.raw_bank_events` with matching event ID, request ID, and payload.
- Pipelines read a Bronze snapshot with 2,100 rows and published AI-ready snapshot `5007279157676519645` with 2,100 rows. ML read that exact snapshot. The maximum absolute ONNX probability difference was `1.19e-7`.
- Each RustFS node served the same five expected objects. The verification matched the ONNX model and Parquet SHA-256 hashes and checked the snapshot and row-count metadata.

The 2,100 rows describe the snapshot selected by Pipelines while the sink was still ingesting. This run sampled Bronze delivery by marker and did not establish final reconciliation of the 4,824 messages.

## Final Bronze reconciliation

The follow-up reused the verified images and launched a fresh stack. After Generator and Loadtest finished, Bank outbox depth was zero. Iggy counts stayed stable for three samples. Bronze reached 4,763 rows and returned the same snapshot on two successive polls.

| Check | Result |
| --- | ---: |
| MongoDB events | 4,763 |
| Iggy messages on each replica | 4,763 |
| Distinct Bronze event IDs | 4,763 |
| Missing or extra event IDs | 0 |
| Duplicate Bronze rows | 0 |
| Original JSON SHA-256 mismatches | 0 |

The verifier read every retained Iggy message on every replica by partition and offset, without committing consumer offsets. It compared the complete MongoDB, Iggy, and Bronze ID sets and checked each Bronze `raw_json` hash against the corresponding Iggy message bytes. The settled Bronze snapshot was `9160071994140643926`. A second check reproduced the exact match from the saved IDs and hashes.

## Operational findings

- Iggy Connect must reach the literal addresses advertised by Iggy for leader redirection. Attaching the connector to the broker replica network resolved the redirect timeouts.
- Generate a Bank event and confirm the `saltation/bank_events` topic exists before starting the sink. During an intermediate run, the sink skipped initialization because the topic was absent. Restarting it after topic creation resumed ingestion.
- The first reconciliation attempt reached 4,796 Bronze rows, but the verifier failed during hash lookup. The successful rerun saved the source IDs and hashes before comparing them.

Both successful runs exited with code 0. Test containers, volumes, and networks were removed. The seven application images were retained on OCI for reuse.

## Evidence

The evidence paths below are relative to the repository root and available on the verification workstation.

- E2E result and job output are in `.evidence/oci/sal-3node-20261129084643/`, including `replicated-end-to-end.json`, `pipelines.json`, `ml.json`, and `run-retry.log`.
- Bronze reconciliation is in `.evidence/oci/sal-bronze-20261129093419/`, including `comparison.json`, `run.log`, and the saved Iggy, MongoDB, and Bronze ID and hash files.
