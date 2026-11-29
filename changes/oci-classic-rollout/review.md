# OCI classic rollout review

Reviewed implementation commit `cecd9145919ecbe0ba1a34c610221c812ec93a4a` against `REVIEW.md`, the approved plan and the product baseline. The approval binds plan SHA-256 `85a746f9f00fe9c94b31152336e9b3ab6d4c0de0ddc861bb3de55e3b07a3ba47`.

## Verification

- The isolated OCI ARM64 run of `python3 scripts/repo.py verify --change oci-classic-rollout --base origin/main --head HEAD --full` completed with all 27 checks passed. `repo.py status` passed. The full run is recorded in `.evidence/20261129T151726879926Z/evidence.json`.
- In the capped recovery test, Spark resumed the HDFS checkpoint from 23 to 25 after Kafka restarted. Replaying all input retained snapshot `5067347274836587856`. MongoDB, Kafka and Bronze reconciled all 25 events. Evidence is under `.evidence/benchmarks/oci-classic-rollout/e2e.ubKoWD/`.
- The three-node proof verified Kafka quorum and ISR, HDFS replication and YARN placement. Spark placed a driver and executor on different NodeManagers. Kafka writes and HDFS reads continued after a single failure. Evidence is under `.evidence/benchmarks/oci-classic-rollout/topology/`.
- The sized Bronze phase finished YARN application `application_1795964787817_0001` with snapshot `6860979141323619176`. Its HDFS committed offset matched the Kafka end offset `172265`. Effective cgroup limits fit the approved per-phase host ceilings. Evidence is under `.evidence/benchmarks/oci-classic-rollout/workload-capped-n3/` and `capped-runtime/`.

## Open findings

1. **Important — OCI workload qualification.** The capped N-1 and N-2 runs each missed one prescribed dispatch. The first capped N-3 run OOM-killed the driver. The fresh N-3 run under the revised memory limit completed without an OOM, and the Oracle verifier could not resolve every request outcome. Exact workload, N-5 reconciliation and N-8 stability proof remain open for the capped combination. Keep raw run results in ignored evidence.
2. **Important — private qualification targets.** `loadtest/saltation_loadtest/verify_host.py` requires loopback-published Bank metrics, Bank API and Oracle targets. The approved test composition leaves those ports unpublished. The isolated measurements reused the prescribed scenario and Oracle validators, with a separate resource audit. Acceptance requires a host verifier that binds the private endpoints and retains per-attempt evidence independently of Oracle reconciliation.

The candidate meets the observed delivery, replay and snapshot correctness checks. OCI operating limits and rollout acceptance remain pending. The reviewed diff contains neither credentials nor Oracle performance measurements.
