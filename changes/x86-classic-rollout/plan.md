# Implementation Plan

## Summary

Deploy Saltation on the native x86-64 VMware lab with the Rust Bank, Rust transfer load test, Alloy, Loki, Prometheus, Grafana, Kafka in KRaft mode, HDFS, Spark on YARN, and Iceberg. Exercise the shared event and Bronze contracts established by the OCI classic rollout. Keep MongoDB operational event delivery and the isolated truth store active. Use the native generator delivery defined in the product specification for the synthetic fixture.

## Files and components that change

- `infra/lab/` owns the VMware role definitions, native Ansible service installation, private connectivity rules and x86 validation commands. Reuse the existing Bank, Oracle, MongoDB and Web VM roles and add the classic platform and observability roles.
- `docs/runbooks/x86-classic-rollout.md` records the pinned upstream versions, startup and shutdown order, guarded initialization and service-level readiness. It links the x86 evidence procedure.
- Use the shared Kafka publisher and Spark Bronze job from the OCI classic rollout. While that rollout is under review, pin its reviewed candidate revision for isolated compatibility tests. Use the merged shared contracts for the final x86 verification.

## Order of work

1. Record the intended x86 service placement and verify exact-version artifact availability, release checksum or signature sources, start order and persistent initialization guards in `docs/runbooks/x86-classic-rollout.md`. Validate the Ansible topology with `ansible-inventory --list` and syntax-check every playbook. Use the SATA SSD at `D:\VMware\VirtualMachines` for VMs on ROOM-WIN. Record measured available memory and paging before allocating the added roles.
2. In `infra/lab/`, deploy Kafka, HDFS and YARN on the bridged private lab network, then install the matching Spark and Iceberg runtime. Confirm one successful Kafka produce and consume cycle, live HDFS DataNodes with `hdfs dfsadmin -report`, and active NodeManagers with `yarn node -list`. Re-run configuration and verify persistent broker, NameNode and checkpoint identities.
3. Extend the native Bank wiring and observability under `infra/lab/`. Verify Oracle, MongoDB, Bank and Web health, Prometheus scrape success, a fresh Bank log reaching Loki through Alloy, and the Grafana data sources. Keep internal and monitoring listeners within the lab trust boundary.
4. Send a fixed synthetic workload through the Bank, run Bronze on YARN and verify the exact published Iceberg snapshot. Reconcile complete canonical event ID and payload sets across MongoDB, Kafka and Bronze. Restart a sink, resume from its checkpoint and prove that replay adds zero duplicate Bronze IDs. Run the Rust transfer smoke under serial Cargo with `CARGO_BUILD_JOBS=1`. Use the same acceptance workload and ledger verification where benchmarking is requested.
5. Run `python3 scripts/repo.py status --change x86-classic-rollout`, `python3 scripts/repo.py verify --change x86-classic-rollout --full` and the runbook's native x86 test. Record the reviewed revision, check outcomes and evidence references.

## Expected byproducts and cleanup

- Record the Windows host, lab checkout, VM names and disk paths, service data and test run IDs. Keep the owner-approved lab on the SATA SSD. Preserve state and private credentials for subsequent lab use.
- Store raw validation and performance evidence under `.evidence/benchmarks/x86-classic-rollout/`. Keep credentials and Oracle performance details private. Remove only identified task-owned scratch files after evidence is retained. Gracefully stop task-owned test jobs and services in runbook order when the lab is released.

## Tests and proof

Require fresh x86 evidence of all service health checks, Bank ledger and daily-close integrity, complete dual-sink and Bronze reconciliation, Iceberg snapshot readback through the shared contract, Spark driver and executor execution under YARN, checkpoint restart and observability delivery. Record Windows and guest memory, paging, and service restarts while the combined stack runs. Treat missing evidence as incomplete.

## Risks and mitigations

ROOM-WIN has approximately 32 GiB of RAM, and the current five workload VMs are configured for 20 GiB before the controller. Size the combined footprint with measured host and guest headroom. Keep batch and workload drivers serialized. Preserve the existing lab VMs while wiring new services and keep credentials in private files on the controller.

## Rollback or recovery

Stop the synthetic driver and YARN application, then the Bronze ingestion services. Preserve Kafka, HDFS and Iceberg state. Revert the Bank routing to the existing MongoDB delivery configuration for the isolated lab and reconcile pending outbox records before resuming tests. Follow the runbook to shut down guests gracefully.
