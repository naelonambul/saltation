# Decisions

[한국어](DECISIONS.ko.md)

This ledger records material product, architectural, and operational decisions across Saltation's Git history, replacing the retired `changes/` packet archive.

## 2026-11-12 — Establish KFTC Open Banking / Oracle 19c EE baseline and API-first delivery

Anchor Saltation on Oracle Database 19c EE, a Rust banking server (`bank/`), a transactional outbox, and an isolated synthetic generator (`truth` separate from operational stores). Defer Stage 7 web UI work until the API server stages finish, and include debit card payments and overseas card misuse (Scenario G) in the baseline. [PR #1](https://github.com/naelonambul/saltation/pull/1), [PR #6](https://github.com/naelonambul/saltation/pull/6), [PR #7](https://github.com/naelonambul/saltation/pull/7)

## 2026-11-15 — Record every API request outcome and rejected money-moving attempt

Emit a `request.completed` event for every eligible Service API request and persist rejected money-moving attempts (`TRANSACTION_REQUEST` with status `REJECTED`) so downstream FDS pipelines observe failed and rejected fraud signals alongside committed postings. [PR #9](https://github.com/naelonambul/saltation/pull/9)

## 2026-11-16 — Replace C-based Oracle driver with pure-Rust `oracledb` and FIFO session pool

Adopt Oracle's pure-Rust `oracledb` driver to remove Oracle Instant Client container dependencies, wrapped in an adapter-owned FIFO session pool that sets every session to `+09:00` (KST) and enforces bounded wait timeouts (`503` on saturation). [PR #13](https://github.com/naelonambul/saltation/pull/13)

## 2026-11-16 — Exclude measured Oracle Database benchmark figures from public repository

Keep raw Oracle timings, latencies, and wait statistics out of tracked documentation and pull requests to comply with OTN developer-license terms, enforced by CI disclosure checks and `REVIEW.md`, while retaining structural SQL/index tuning methodology and scripts. [PR #15](https://github.com/naelonambul/saltation/pull/15), [PR #17](https://github.com/naelonambul/saltation/pull/17), [PR #22](https://github.com/naelonambul/saltation/pull/22), [PR #67](https://github.com/naelonambul/saltation/pull/67)

## 2026-11-21 — Add native Docker-free x86-64 VMware multi-VM lab topology

Maintain dual-deployment parity between OCI ARM64 Docker Compose and native x86-64 Linux VMs provisioned with Terraform and Ansible (`win-vmware-lab`), separating Oracle, MongoDB, Bank, Web, and Generator onto dedicated guests. [PR #29](https://github.com/naelonambul/saltation/pull/29), [PR #30](https://github.com/naelonambul/saltation/pull/30), [PR #75](https://github.com/naelonambul/saltation/pull/75)

## 2026-11-23 to 2026-11-28 — Enforce OCI ARM resource budgets, F-27a maintenance window, and loopback trust

Cap OCI 4 vCPU / 24 GB RAM workloads per operational phase with static and runtime cgroup preflight checks, enforce loopback-only host bindings, and add the F-27a midnight settlement maintenance window and F-32 session reuse. [PR #36](https://github.com/naelonambul/saltation/pull/36), [PR #58](https://github.com/naelonambul/saltation/pull/58), [PR #68](https://github.com/naelonambul/saltation/pull/68)

## 2026-11-28 — Enforce fail-closed OpenAPI and event-payload contracts

Gate contract drift with an OpenAPI-checked generator contract registry and per-event JSON Schemas under `contracts/schemas/`, failing CI whenever producers or endpoints diverge from published contracts. [PR #70](https://github.com/naelonambul/saltation/pull/70), [PR #71](https://github.com/naelonambul/saltation/pull/71)

## 2026-11-29 — Adopt Apache Kafka, Hadoop HDFS, Iceberg, and Spark on YARN (Classic stack)

After prototyping an all-Rust downstream stack (Iggy, RustFS, Lakekeeper, Sail in [PR #74](https://github.com/naelonambul/saltation/pull/74)–[PR #85](https://github.com/naelonambul/saltation/pull/85)), split `pipelines/` and `ml/` into top-level modules and standardize on Apache Kafka (KRaft), Hadoop HDFS, Apache Iceberg, and Spark on YARN across both OCI ARM64 and x86-64 deployments. [PR #80](https://github.com/naelonambul/saltation/pull/80), [PR #87](https://github.com/naelonambul/saltation/pull/87)

## 2026-11-30 to 2026-12-03 — Migrate load testing and synthetic generator to Rust

Replace the Python load driver and synthetic generator with native Rust binaries (`saltation-loadtest`, `saltation-gen`) to eliminate Python GC dispatch misses under N-1..N-3 offered loads and unify generator execution. [PR #88](https://github.com/naelonambul/saltation/pull/88), [PR #90](https://github.com/naelonambul/saltation/pull/90), [PR #109](https://github.com/naelonambul/saltation/pull/109)

## 2026-12-01 — Use Classic by default on OCI ARM64

Use Classic as the OCI ARM64 MLOps deployment so it has one supported pipeline and operator path. [PR #91](https://github.com/naelonambul/saltation/pull/91)

## 2026-12-02 to 2026-12-05 — Unify bank ingress on `:8080` and add MyData Tier 1/2 with snapshot isolation and durable recovery

Unify ingress onto `:8080` with separated `X-Sim-Token` / `X-Internal-Token` and ATM terminal authentication. Add MyData Tier 1/2 domains (installment, insurance, savings, investment, pension) using `SET TRANSACTION READ ONLY` typed read projections and rollover-safe pending-operation reconciliation. [PR #105](https://github.com/naelonambul/saltation/pull/105), [PR #106](https://github.com/naelonambul/saltation/pull/106), [PR #108](https://github.com/naelonambul/saltation/pull/108), [PR #112](https://github.com/naelonambul/saltation/pull/112), [PR #113](https://github.com/naelonambul/saltation/pull/113), [PR #119](https://github.com/naelonambul/saltation/pull/119), [PR #129](https://github.com/naelonambul/saltation/pull/129)

## 2026-12-04 — Enforce Service/Core boundaries in a multi-crate Cargo workspace

Split `bank/` into `bank-common`, `bank-core`, `bank-service`, and root `bank` so `bank-service` has zero compile-time dependency on `bank-core`, `rdkafka`, `mongodb`, `shared::ledger`, or `outbox_relay`, enforced by CI `cargo tree` boundary gates. [PR #117](https://github.com/naelonambul/saltation/pull/117)

## 2026-12-05 — Route self-hosted Oracle CI to macOS ARM64 Mac mini runner

Move Oracle integration and weekly fresh-DB workflows off OCI onto the self-hosted macOS ARM64 Colima runner to isolate CI load from the live OCI stack, while keeping trusted-base docs-only CI routing. [PR #25](https://github.com/naelonambul/saltation/pull/25), [PR #93](https://github.com/naelonambul/saltation/pull/93), [PR #125](https://github.com/naelonambul/saltation/pull/125), [PR #134](https://github.com/naelonambul/saltation/pull/134)

## 2026-12-06 — Add passive IDS and ONNX scoring

Use Snort 3 as a passive IDS and carry its events through the Classic Spark/YARN Bronze and Silver pipeline. Use the Rust `saltation-ids` ONNX scorer for decisions from the trained model. This gives the bank a security data path without putting the detector inline. Status: Snort 3, Alloy, Security Silver, and offline `ids-baseline` training are wired for OCI Compose, and `saltation-ids` is delivered as a pure-Rust library verified in CI; live Kafka consumer integration (`detect/`) remains planned Stage 12 work. [PR #135](https://github.com/naelonambul/saltation/pull/135), [PR #136](https://github.com/naelonambul/saltation/pull/136)

## 2026-12-06 — Retire the optional Rust platform

Keep Classic as the deployment platform and remove the optional Rust stack to avoid maintaining two paths. Keep the Rust `saltation-ids` scorer and test it in CI. [PR #137](https://github.com/naelonambul/saltation/pull/137)

## 2026-12-06 — Run the bank as a modular monolith

Replace internal `bank-core` HTTP RPC (introduced in [PR #96](https://github.com/naelonambul/saltation/pull/96)–[PR #103](https://github.com/naelonambul/saltation/pull/103)) with in-process `CoreOps` calls. Keep the bank's Cargo workspace module boundaries while removing the private network boundary and split-process operational complexity. [PR #138](https://github.com/naelonambul/saltation/pull/138)

## 2026-12-06 — Focus generator and loadtest on MLOps

Simplify `generator` and `loadtest` around synthetic data generation and the workloads needed for MLOps validation. [PR #139](https://github.com/naelonambul/saltation/pull/139)

## 2026-12-07 — Adopt the Issue #64 slim template workflow

Upgrade from Saltation `5cfb287` to template `96b6d732d90970972e857e5a5405f8624a6714b7`. Retire `changes/` and `scripts/repo.py` and keep historical packets in Git history. Record product requirements in root documents, material choices here, and verification and rollback in PRs. Run product checks directly in CI and preserve trusted-base routing, Oracle OTN disclosure checks, and the required `summary`. [PR #141](https://github.com/naelonambul/saltation/pull/141), [Template issue #64](https://github.com/naelonambul/sdlc-project-template-agent/issues/64)

## 2026-12-07 — Add native x86-64 Classic 3-node Kafka and HDFS/YARN lab playbooks

Extend the Windows VMware lab to an 11-VM Classic profile (3 Kafka KRaft brokers and 3 HDFS/YARN data VMs within 32 GB host RAM) with storage-persistence and Bronze checkpoint/reconciliation verification playbooks. [PR #144](https://github.com/naelonambul/saltation/pull/144)

## 2026-12-08 — Standardize Oracle DML SQL formatting with `scripts/sql_fmt.py`

Add a stdlib-only Python Oracle SQL formatter and linter (`scripts/sql_fmt.py`) with token-equivalence verification, formatting 505 DML `.sql` files to a left-aligned keyword gutter, vertical `AS`/`=` alignment, and `WHERE 1=1` multi-`AND` convention without adding trailing semicolons rejected by `oracledb`. [PR #145](https://github.com/naelonambul/saltation/pull/145)
