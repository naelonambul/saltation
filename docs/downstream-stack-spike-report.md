# Downstream Stack Spike & Resource Comparison Report (Pre-Stage 9)

> **Scope & Compliance Note:** This document records pre-Stage-9 deployment, smoke-test, and CPU/RAM calibration measurements for the Rust-native downstream stack (`Apache Iggy`, `RustFS`, `Lakekeeper` + `PostgreSQL`, `Sail`) and the Classic JVM comparison stack (`Apache Kafka`, `Apache Hadoop`, `Apache Spark`). Core banking services (`bank`, `oracle`, `mongo`, `web`, observability) were co-resident for resource-budget calibration only and were **not** wired to the downstream stack yet (end-to-end live traffic comparison begins in Stages 9–13). Per `REVIEW.md`, no Oracle Database throughput, latency, wait times, execution-plan statistics, or Oracle-backed benchmark durations are included. Raw captures are stored locally in ignored `.evidence/benchmarks/downstream-stack-spike/2026-11-28/summary.json`.

---

## 1. x86-64 Native (`win-vmware-lab`, Docker-Free) — 15-VM Head-to-Head

Measured on a single Windows 11 VMware Workstation Pro host (`Intel Core i5-1340P 12C/16T`, `31.2 GB RAM`) using native Linux VMs (`oraclelinux-8` for core DB, `ubuntu-24.04` for all other services; no Docker).

Both phases ran the exact same **9 Core + Observability VMs** continuously (`saltation-oracle` 4C/8G, `saltation-mongo` 2C/4G, `saltation-bank` 4C/4G, `saltation-web` 2C/2G, `saltation-gen` 2C/2G, `saltation-alloy` 1C/1G, `saltation-loki` 1C/1G, `saltation-prometheus` 1C/1G, `saltation-grafana` 1C/1G; guest `used` sum `3.78–3.79 GiB`), swapping only the **6 downstream VMs**:

- **15-VM Rust-Native (`6 downstream VMs`):** `iggy-1/2/3` (`2C/2G` × 3) + `(rustfs + sail)` × 3 (`2–4C/4G` × 3, with `lakekeeper` + `postgresql` on node 1).
- **15-VM Classic JVM (`6 downstream VMs`):** `kafka-1/2/3` (`2C/2G` × 3, Apache Kafka `4.0.0` KRaft quorum, `-Xmx512m`) + `(hadoop + spark on yarn)` × 3 (`2C/4G` × 3, Apache Hadoop `3.4.1` HDFS + YARN `ResourceManager`/`NodeManager` with JDK 17 `--add-opens` + Apache Spark `3.5.5` submitted via `--master yarn`, `dfs.replication=3`, `HADOOP_HEAPSIZE_MAX=512m`, `YARN_HEAPSIZE=512`).

### Head-to-Head Summary

| Metric | 15-VM Rust-Native | 15-VM Classic JVM (Spark on YARN) | Delta |
| --- | :---: | :---: | --- |
| **Host RAM (Idle → Post-Smoke)** | **`21.38 GB → 21.50 GB`** *(9.70 GB free)* | **`23.59 GB → 26.78 GB`** *(4.42 GB free)* | **Rust saves `5.28 GB` post-smoke** |
| **Host CPU Load (Idle → Post-Smoke)** | **`4% → 4%`** | **`4% → 13%`** | Identical idle; Rust `~3.2×` lower post-smoke |
| **Downstream 6-VM Guest `used` Sum** *(incl. Ubuntu OS)* | **`2.72 GiB`** (`2,784 MiB`) | **`5.15 GiB`** (`5,275 MiB`) | **Rust saves `2.43 GiB`** |
| **Est. Downstream Service RAM** *(excl. ~1.92 GiB base OS)* | **`~0.80 GiB`** | **`~3.23 GiB`** | **Rust `~4.0×` lower** |
| **Downstream 1-min Load Averages** | `0.00 / 0.00 / 0.00 / 0.00 / 0.07 / 0.00` | Kafka: `0.00 / 0.03 / 0.04`<br/>HDFS+YARN: `0.82 / 0.25 / 0.33` | Lower batch load on Rust |
| **10,000-Row Batch Smoke** | Sail Iceberg: **`0.49s` write / `0.06s` read** | Spark on YARN + HDFS: **`5.39s` write / `1.39s` read** | **~11× faster write / ~23× faster read** |

### Isolated Downstream Smoke Verification (x86-64 Native)

- **Rust-Native Bridged LAN Smoke (3-VM role-separated: `saltation-iggy`, `saltation-lake`, `saltation-sail`):**
  - `Apache Iggy 0.9.0`: 5,000 events (10 × 500 HTTP batches) in **`0.029s`**; `iggy-server` RSS **`121.2 MiB`**.
  - `Sail v0.7.3` → `Lakekeeper v0.15.1` + `RustFS 1.0.7`: 10,000-row Iceberg `INSERT` **`0.15s`**, SCD Type 2 `MERGE INTO` (50 rows) **`0.08s`**, Point-in-Time range join (9,300 matched rows) **`0.05s`**; `sail` peak `VmHWM` **`186.5 MiB`**.
  - `RustFS 1.0.7` RSS **`119.2 MiB`**, `Lakekeeper v0.15.1` RSS **`81.4 MiB`**, `PostgreSQL 16` RSS **`40.3 MiB`**.
- **Classic 6-VM Cluster Smoke (`kafka-1/2/3` + `hs-1/2/3`, no core VMs):**
  - `Apache Kafka 4.0.0` KRaft 3-node quorum (`3/3` voters, `MaxFollowerLag=0`): 5,000 records (`acks=all`, `replication-factor=3`) at **`7,342 records/sec`** (~`0.68s`, `p50=140ms`, `p95=200ms`); 3 Kafka JVMs RSS **`1,134 MiB`**.
  - `Apache Hadoop 3.4.1` (`3` live DataNodes) + `Apache Spark 3.5.5` (`3` alive Workers): 10,000-row HDFS Parquet write **`15.37s`**, read count **`8.04s`**.

---

## 2. OCI ARM64 (`infra/compose/`, Docker Compose)

Measured on the OCI Always Free Ampere A1 host (`aarch64`, `4 vCPU`, `23 GiB RAM`, `0B` swap) with explicit container CPU and memory limits and zero OOM kills or restarts.

| Scenario | Containers | Downstream Mem (`docker stats`) | Host `free -h` (`used` / `avail`) | Host Load / CPU | Smoke Result |
| --- | :---: | :---: | :---: | :---: | --- |
| **Rust 4-Pack Isolated** (`iggy`, `rustfs`, `lakekeeper`, `catalog-pg`, `sail`) | 5 | Idle **`230.0 MiB`** → Post-smoke **`332.5 MiB`** *(always-on 4: `257.2 MiB`)* | — | < 2% of 1 core | Iggy 5,000 events **`0.053s`**; Sail 10K `INSERT` **`0.37s`**, `MERGE` **`0.16s`**, PIT join **`0.04s`** |
| **Core (9) + Rust 4-Pack (5)** | 14 | **`304.7 MiB`** (`~0.30 GiB`) | **`6.4 GiB` / `17.0 GiB`** | ~7.3% of 1 core | All 14 containers healthy |
| **Core (9) + 6-Node Rust Equiv. (8)** (`iggy × 3`, `rustfs`, `lakekeeper`, `pg`, `sail × 2`) | 17 | Idle **`476.4 MiB`** → Post-smoke **`715.6 MiB`** | **`6.5 GiB` / `16.0 GiB`** | Load **`0.11 → 0.24`** | Iggy-1 5,000 events **`0.114s`**; Sail-1 10K write **`0.62s`**, read **`0.20s`** |
| **Core (9) + Symmetric Rust Cluster (11)** (`iggy × 3`, `rustfs × 3`, `sail × 3`, `lakekeeper`, `pg`) | 20 | Idle **`530.0 MiB`** → Post-smoke **`591.7 MiB`** *(~0.58 GiB)* | **`6.6 → 6.8 GiB` / `16.0 GiB`** | Load **`0.20 → 0.17`** *(downstream CPU `3.82%` of 1 core)* | Iggy-1 5,000 events **`0.097s`**; Sail-1 10K write **`0.71s`**, read **`0.19s`** |

---

## 3. Verified Operational Findings for Stages 9–11

1. **Apache Iggy `0.9.0` `io_uring` & Docker seccomp:** OCI kernel has `kernel.io_uring_disabled=0`, but Docker's default seccomp profile blocks `io_uring_setup`/`io_uring_enter`/`io_uring_register`. Containers require an `io_uring`-allowing seccomp configuration (e.g., `seccomp:unconfined` paired with `cap_drop: [ALL]` and `no-new-privileges: true`) plus `ulimits.memlock: -1` (or `LimitMEMLOCK=infinity` on systemd).
2. **Apache Iggy `0.9.0` config & native build deps:** `IGGY_SYSTEM_PATH` was replaced by `IGGY_PATH`; binding `0.0.0.0:8090` requires `IGGY_NODE_ADVERTISED_ADDRESS=<host-or-service>`; HTTP topic creation expects integer `message_expiry` / `max_topic_size` (`0` = unlimited) and message append returns `201 Created`. Native Linux x86-64 builds from `apache/iggy` tag `server-0.9.0` build `iggy-server`, `iggy-connectors`, and `libiggy_connector_iceberg_sink.so` in one workspace and require `libhwloc-dev`, `libudev-dev`, `cmake`, and `protobuf-compiler`.
3. **Lakekeeper ↔ RustFS port collision:** Lakekeeper's default metrics port (`9000`) collides with RustFS's S3 API port (`9000`) when co-located. Pin `LAKEKEEPER__METRICS_PORT=9102`.
4. **RustFS `1.0.7` container permissions:** Runs as UID `10001`, expects writable `/tmp` (`tmpfs: [/tmp]`), and works cleanly with Docker named volumes and `RUSTFS_ENABLE_SCANNER=false`.
5. **Sail `v0.7.3` ARM64 distribution & Iceberg timezone:** `ghcr.io/lakehq/sail:0.7.3` returned `denied` on anonymous pull; installing `pysail==0.7.3` + `pyspark-client==4.2.0` on `python:3.12-slim` uses official `amd64`/`arm64` wheels cleanly. Ubuntu's default `Etc/UTC` fails Sail's Iceberg `Timestamptz` conversion, so set `TZ=UTC` and `spark.conf.set("spark.sql.session.timeZone", "UTC")`.
6. **Broker isolation principle:** Consistent with classic Kafka vs. Hadoop/Spark best practices (preventing OS Page Cache pollution and disk I/O contention), deploy `Apache Iggy` on dedicated streaming nodes separate from batch storage/compute nodes.
