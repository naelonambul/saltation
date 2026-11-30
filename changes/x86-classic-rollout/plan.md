# Implementation Plan

## Summary

Deploy Saltation on the native x86-64 VMware lab with the Rust Bank, Rust transfer load test, Alloy, Loki, Prometheus, Grafana, Kafka in KRaft mode, HDFS, Spark on YARN, and Iceberg. Exercise the shared event and Bronze contracts established by the OCI classic rollout. Keep MongoDB operational event delivery and the isolated truth store active. Use the native generator delivery defined in the product specification for the synthetic fixture.

Use environment-specific deployment topologies. OCI ARM64 keeps its existing Compose service placement and storage configuration. Windows VMware uses six Classic VMs on the bridged lab network with independent virtual disks under `D:\VMware\VirtualMachines`:

| Nodes | Roles |
| --- | --- |
| `saltation-kafka-1` through `saltation-kafka-3` | One Kafka broker and KRaft controller per VM. Three controllers in the quorum, three replicas for `bank_events`, `min.insync.replicas=2`, and producer `acks=all`. |
| `saltation-data-1` through `saltation-data-3` | One HDFS DataNode and one YARN NodeManager per VM. Use three HDFS block replicas. Run Spark driver and executor containers on YARN. |
| `saltation-data-1` | Also hosts the single NameNode, single ResourceManager, and Spark submission entry point. |

Keep the Iceberg warehouse and the durable Bronze checkpoint in HDFS. The virtual disks share the physical SATA SSD. This topology exercises loss of a broker or a worker VM that does not hold the HDFS and YARN master roles. Physical host and disk failure and HA for NameNode and ResourceManager are outside this rollout.

## Files and components that change

- `infra/lab/` owns the VMware inventory, native Ansible service installation, private connectivity rules and x86 validation commands. Reuse the existing Bank, Oracle, MongoDB, Web, Generator and observability roles. Split the Classic role into Kafka quorum members and HDFS/YARN nodes.
- `docs/runbooks/x86-classic-rollout.md` records the pinned upstream versions, startup and shutdown order, guarded initialization and service-level readiness. It links the x86 evidence procedure.
- Use the shared Kafka publisher and Spark Bronze job from the OCI classic rollout. While that rollout is under review, pin its reviewed candidate revision for isolated compatibility tests. Use the merged shared contracts for the final x86 verification.

## Order of work

1. Update `infra/lab/vms.classic.example.json` and `docs/runbooks/x86-classic-rollout.md` with the six roles, exact artifact versions and digest sources, startup order, storage locations, and host and guest memory measurements. Check `lab.cmd up --dry-run` on Windows for exactly six creates and zero replacements or deletions. Validate distinct VM identities, addresses and disk paths on the controller with `ansible-inventory --list`. Syntax-check the Ansible playbooks on the VMware controller.
2. Update the native Classic playbooks and templates under `infra/lab/ansible/` for routable Kafka, HDFS and YARN listeners restricted to the required lab peers, stable per-node IDs and independent persistent state. Bootstrap the Kafka nodes with the same cluster ID. Guard HDFS format against existing NameNode or DataNode state. Confirm one successful Kafka produce/consume cycle, three in-sync replicas with the Kafka topic describe command, three live DataNodes with `hdfs dfsadmin -report`, three block replicas with `hdfs fsck`, and three active NodeManagers with `yarn node -list`. Reapply configuration and check storage IDs remain stable.
3. In `infra/lab/ansible/classic-bank.yml` wire Bank to the three broker endpoints. Preserve the single-node lab state and record the original endpoint for rollback. Before switching the synthetic writer, stop the generator and wait for the original outbox to drain. Start the new cluster with a separate run ID, empty topic, and fresh HDFS warehouse and checkpoint. Verify Bank, Web, Oracle and MongoDB health, run `observability.yml` to verify logs and metrics, and retain old broker and HDFS state for rollback.
4. Extend `infra/lab/ansible/classic-check-bronze.yml` and the Classic proof scripts to drive the Windows fixture and record the exact Kafka interval, Bronze snapshot, YARN driver and executor placement, and complete MongoDB/Kafka/Bronze reconciliation for the new run. Capture the MongoDB event ID baseline immediately before cutover and independently export all new events after the run so the comparison can detect missing Kafka events while preserving existing MongoDB data. With one broker VM stopped, verify writes continue and the broker rejoins in sync. With one worker VM other than `saltation-data-1` stopped, verify HDFS can read existing blocks and YARN runs a Spark job on the remaining nodes. Restore the VM and verify full worker count and block replication. Verify HDFS checkpoint resume and replay without adding duplicate Bronze IDs. Run `classic-check-ledger.yml` and `classic-loadtest.yml` on Windows VMware with Cargo serialized and `CARGO_BUILD_JOBS=1`.
5. Run `python3 scripts/repo.py status --change x86-classic-rollout`, run the runbook's native x86 tests and applicable repository checks on Windows or its VMware guests, and record the results and evidence references. Record any checks that cannot run there as blocked. The previous single-node fixture remains a compatibility proof. The six-node result uses the merged shared contracts for final verification.

## Expected byproducts and cleanup

- Record the Windows host, lab checkout, VM names and disk paths, service data and test run IDs. Keep the owner-approved lab on the SATA SSD. Preserve state and private credentials for subsequent lab use.
- Retain the new VM disks and Kafka and HDFS state as the x86 lab. Retain the original Classic VM and its disk and evidence through cutover. A shutdown after drain preserves that fallback. VM or disk deletion requires a separate owner decision.
- Store raw validation and performance evidence under `.evidence/benchmarks/x86-classic-rollout/`. Keep credentials and Oracle performance details private. Remove only identified task-owned scratch files after evidence is retained. Gracefully stop task-owned test jobs and services in runbook order when the lab is released.

## Tests and proof

Require fresh x86 evidence of all service health checks, Bank ledger and daily-close integrity, complete dual-sink and Bronze reconciliation, Iceberg snapshot readback through the shared contract, Spark driver and executor execution under YARN, checkpoint restart and observability delivery. Record Windows and guest memory, paging, and service restarts while the combined stack runs. Treat missing evidence as incomplete.

## Risks and mitigations

ROOM-WIN has approximately 32 GiB of RAM, and the original five workload VMs are configured for 20 GiB before the controller. Size Kafka JVM heaps, HDFS and YARN daemons, Spark containers and VM RAM together from measured host and guest headroom. Measure paging and restarts while the six-node stack is active. Keep batch and workload drivers serialized. After recording the original Classic state, shut down that VM gracefully if concurrent operation would exceed available memory. Preserve its disk and other existing VMs. Keep credentials in private files on the controller.

## Rollback or recovery

Stop the synthetic driver and YARN application, record topic offsets and outbox state, and preserve both clusters' Kafka, HDFS and Iceberg data. Before directing Bank to the original broker again, reconcile any remaining outbox records and record which Kafka cluster acknowledged the cutover events. Restart the original Classic VM if needed, restore the saved Bank endpoint and verify that delivery is healthy before resuming the original fixture. Follow the runbook to shut down guests gracefully.
