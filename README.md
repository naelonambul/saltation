<div align="center">

<img src="docs/assets/saltation-banner.jpg" alt="Desert dunes with rising sand" width="100%" />

# sal·ta·tion (/sælˈteɪʃən/)

**Simulated Korean Open-Banking server and synthetic fraud generator for real-time FDS & MLOps pipelines.**

**English** | [한국어](README.ko.md) · [Architecture Decisions](DECISIONS.md)

<br />

![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![Oracle 19c](https://img.shields.io/badge/Oracle_19c-F80000?style=for-the-badge)
![MongoDB](https://img.shields.io/badge/MongoDB-47A248?style=for-the-badge&logo=mongodb&logoColor=white)
![TypeScript](https://img.shields.io/badge/TypeScript-3178C6?style=for-the-badge&logo=typescript&logoColor=white)
![React](https://img.shields.io/badge/React-20232A?style=for-the-badge&logo=react&logoColor=61DAFB)
![OpenAPI](https://img.shields.io/badge/OpenAPI-6BA539?style=for-the-badge&logo=openapiinitiative&logoColor=white)
<br />
![Apache Kafka](https://img.shields.io/badge/Apache_Kafka-231F20?style=for-the-badge&logo=apachekafka&logoColor=white)
![Apache Hadoop](https://img.shields.io/badge/Apache_Hadoop-66CCFF?style=for-the-badge&logo=apachehadoop&logoColor=black)
![Apache Spark](https://img.shields.io/badge/Apache_Spark-E25A1C?style=for-the-badge&logo=apachespark&logoColor=white)
![Apache Iceberg](https://img.shields.io/badge/Apache_Iceberg-0052CC?style=for-the-badge)
![Snort 3](https://img.shields.io/badge/Snort_3-D32F2F?style=for-the-badge&logo=snort&logoColor=white)
![ONNX](https://img.shields.io/badge/ONNX-005CED?style=for-the-badge&logo=onnx&logoColor=white)
<br />
![Oracle Cloud](https://img.shields.io/badge/Oracle_Cloud-C74634?style=for-the-badge)
![VMware](https://img.shields.io/badge/VMware-607078?style=for-the-badge&logo=vmware&logoColor=white)
![Docker](https://img.shields.io/badge/Docker-2496ED?style=for-the-badge&logo=docker&logoColor=white)
![Terraform](https://img.shields.io/badge/Terraform-844FBA?style=for-the-badge&logo=terraform&logoColor=white)
![Ansible](https://img.shields.io/badge/Ansible-EE0000?style=for-the-badge&logo=ansible&logoColor=white)
![Grafana](https://img.shields.io/badge/Grafana-F46800?style=for-the-badge&logo=grafana&logoColor=white)
![Prometheus](https://img.shields.io/badge/Prometheus-E6522C?style=for-the-badge&logo=prometheus&logoColor=white)
![License](https://img.shields.io/badge/License-MIT-CA8A04?style=for-the-badge)

</div>

---

## Table of Contents

- [Overview](#overview)
- [System Architecture](#system-architecture)
- [Engineering Design](#engineering-design)
  - [1. Immutable KRW Account-Movement Ledger & Lock Ordering](#1-immutable-krw-account-movement-ledger--lock-ordering)
  - [2. Plain Oracle SQL & Pure-Rust `oracledb` Session Pool](#2-plain-oracle-sql--pure-rust-oracledb-session-pool)
  - [3. Transactional Outbox & Backpressure](#3-transactional-outbox--backpressure)
  - [4. Simulated Business Clock & Day Rollover](#4-simulated-business-clock--day-rollover)
  - [5. Channels: Open Banking, ATM & Card Network](#5-channels-open-banking-atm--card-network)
  - [6. Request Outcomes & Rejected Attempts](#6-request-outcomes--rejected-attempts)
- [Fraud Scenarios (A–G), Personas & Ground Truth](#fraud-scenarios-ag-personas--ground-truth)
- [Repository Layout](#repository-layout)
- [Quick Start](#quick-start)
- [Verification & Checks](#verification--checks)
- [Delivery Roadmap](#delivery-roadmap)
- [Development workflow](#development-workflow)

---

## Overview

Public fraud datasets are static tables. They provide no live event stream, no login, device, or session context, no cross-channel activity (mobile app, ATM, card network), and no way to inject a new fraud pattern and measure how a pipeline responds. Production banking data cannot be used outside a financial institution for privacy and regulatory reasons.

Saltation is a self-contained banking server and synthetic traffic generator built to serve as the data source for a real-time financial fraud anomaly detection MLOps pipeline:

1. **Banking Server (`bank/`)**: A Rust API server following the [KFTC Open Banking v3.3.6](spec.md) user-institution specification and the Korean financial MyData bank-sector logical data model in **Oracle Database 19c Enterprise Edition**. It provides demand deposit accounts, transfers, payees, zero-interest term deposits and loans, debit card payments, authentication, and device/session tracking across three channels (mobile web API, simulated ATM, simulated card network) plus a read-only analyst admin API.
2. **Synthetic Activity Generator (`generator/`)**: Uses an internal seeding interface and a simulated business clock to backfill activity over HTTP before switching to live traffic. The default workload targets 20,000 customers and 365 business days. The full-scale run is part of Stage 8. Customer personas (office worker, student, self-employed, elderly) run alongside fraud scenarios **A–G** and benign lookalikes. Ground-truth labels are written to an isolated database (`truth`) that the bank cannot access.
3. **Structured Ledger, Event Stream & Passive IDS**: Relational state lives in Oracle Database; business events (`saltation.log/1`) leave Oracle via a transactional outbox to MongoDB (`bank_logs`) and Apache Kafka (`bank_events`) for Spark/YARN Iceberg Bronze ingestion. On OCI Compose (`infra/compose/security.yml`), Alloy forwards passive Snort 3 alerts to Loki and Kafka (`security_events`), and connection flows to Kafka only, feeding Security Silver (`lake.silver.security_features_1m`) for offline ONNX training (`ml/`). Operational JSON logs (`app.log`) and Prometheus metrics feed Loki and Grafana.
4. **HTTP Detection & A2UI Triage (`detect/`, `web/apps/admin`)**: Standalone Rust `saltation-detect` scores HTTP event batches via `saltation-ids` ONNX, enriches bounded decision/LLM gateways (OpenAI or local `llama.cpp`), and serves A2UI v1.0 surfaces rendered by `@saltation/a2ui` and `@saltation/admin` (EN/KO). See [evaluation](docs/detect-llm-evaluation.md).

> For the rationale behind major architecture, driver, streaming/lakehouse, IDS, and operational choices across the project's history, see the [Decision Ledger](DECISIONS.md) ([한국어](DECISIONS.ko.md)).

---

## System Architecture

The diagram shows the implemented stack (including HTTP `detect/` and the `@saltation/admin` triage app) alongside planned **Stage 8** (Cloudflare Tunnel) and **Stage 12** Kafka consumer integration (dashed borders):

```mermaid
flowchart LR
  classDef duneDark fill:#1E293B,stroke:#D97706,stroke-width:2px,color:#F8FAFC
  classDef dunePlanned fill:#0F172A,stroke:#94A3B8,stroke-width:2px,stroke-dasharray: 5 5,color:#CBD5E1
  classDef duneSpice fill:#78350F,stroke:#F59E0B,stroke-width:2px,color:#FEF3C7
  classDef duneRust fill:#9A3412,stroke:#FB923C,stroke-width:2px,color:#FFF7ED
  classDef duneSand fill:#451A03,stroke:#D97706,stroke-width:2px,color:#FDE68A
  classDef duneBlue fill:#1E3A8A,stroke:#60A5FA,stroke-width:2px,color:#EFF6FF

  subgraph Edge["Edge & Web (`local` Compose / Stage 8 Tunnel)"]
    Browser["Customer / Analyst Browser"]:::duneDark
    CF["Cloudflare Tunnel & Access\n(Planned: Stage 8)"]:::dunePlanned
    Web["nginx :8088 (Mobile SPA)"]:::duneDark
    AdminDev["@saltation/admin :5174 (Vite dev)"]:::duneDark
  end

  subgraph Internal["Internal Network"]
    Gen["Rust Synthetic Generator (saltation-gen)\n(Personas, Scenarios A-G, M1-M4, Lookalikes)"]:::duneSpice
  end

  subgraph Core["Rust Bank Workspace (axum / tokio)"]
    PubL["bank :8080 (single process: bank-service -> CoreOps -> bank-core)"]:::duneRust
    MetL["Metrics :9100 (job=bank)"]:::duneRust
    Relay["Transactional Outbox Relay (MongoDB + Kafka)"]:::duneRust
  end

  subgraph Data["Data & Truth Stores"]
    Oracle[("Oracle Database 19c EE\n(Ledger, Requests, Outbox, Sim Clock)")]:::duneSand
    MongoLogs[("MongoDB: bank_logs\n(Business Events)")]:::duneSand
    MongoTruth[("MongoDB: truth\n(Ground-Truth Labels & Manifests)")]:::duneSand
  end

  subgraph Obs["Observability & Passive IDS"]
    Snort["Passive Snort 3\n(OCI security.yml)"]:::duneBlue
    Alloy["Grafana Alloy\n(job=bank + Snort split)"]:::duneBlue
    Loki[("Loki")]:::duneBlue
    Prom[("Prometheus")]:::duneBlue
    Grafana["Grafana :3000"]:::duneBlue
  end

  subgraph Classic["Classic Streaming, Lakehouse & Offline ML"]
    Kafka["Apache Kafka (KRaft)\n(bank_events, security_events)"]:::duneSpice
    Spark["Spark on YARN\n(Bronze & Security Silver)"]:::duneSpice
    Iceberg[("HDFS / Apache Iceberg\n(Bronze & Security Silver)")]:::duneSand
    ML["Offline ML (ml/)\n(fds-baseline, ids-baseline ONNX)"]:::duneDark
    Detect["HTTP Detect & A2UI (detect/)\n(optional detect.yml :3001)"]:::duneRust
  end

  Browser -->|HTTP in local profile| Web
  Browser -->|HTTP in local profile| PubL
  Browser -.->|HTTPS in Stage 8| CF
  CF -.-> Web
  CF -.-> PubL
  Gen -->|HTTP + X-Sim-Token| PubL
  Gen -->|Journal & labels before HTTP| MongoTruth
  PubL --> Oracle
  Oracle -->|Batches of 500| Relay
  Relay -->|Batch insert| MongoLogs
  Relay -->|Dual-sink publish| Kafka
  Snort -->|Spool| Alloy
  Core -->|JSON lines| Alloy
  Alloy -->|app.log & Snort alerts| Loki --> Grafana
  Alloy -->|security_events| Kafka
  Kafka --> Spark --> Iceberg --> ML
  Kafka -.->|Planned consumer| Detect
  MetL --> Prom --> Grafana
```

For full OCI ARM64 and native VMware x86-64 Classic topologies, see [`docs/architecture/classic-deployment.md`](docs/architecture/classic-deployment.md). Pure-Rust ONNX scoring (`bank/crates/saltation-ids`) is linked into the HTTP-first `detect/` service (not yet wired to a live Kafka consumer or `bank`).

### Listeners & Network Boundaries

Business clients and generators share one combined `bank` process (`:8080`). `bank-service` invokes `bank-core` in-process through the typed `CoreOps` trait (`LocalCoreOps`), preserving compile-time crate isolation without an internal HTTP hop. `/healthz` reports process liveness (`200`). `/readyz` checks Oracle alone (`SELECT 1 FROM DUAL`) and returns `503` if the check fails.

| Listener | Port / Intended caller network | Routes | Context Handling |
|---|---|---|---|
| **bank** | `:8080` (`edge`, `internal`) | `/healthz`, `/readyz`, `/oauth/2.0/**`, `/v2.0/**`, `/mydata/v1/**`, `/savings/v1/**`, `/pension/v1/**`, `/insurance/v1/**`, `/investment/v1/**`, `/installment/v1/**`, `/admin/v1/**`, `/atm/v1/**`, `/card/v1/**`, `/internal/v1/**` | A valid `X-Sim-Token` selects generator context. Internal controls require `X-Internal-Token`. |
| **Metrics** | `bank:9100` (`obs`, loopback `127.0.0.1:9100`) | `/metrics` | Scraped by Prometheus as `job="bank"`; Alloy tails `/var/log/saltation/app*.log` (`job="bank"`). |
| **detect** | `:3000` (`detect.yml`, `127.0.0.1:3001`) | `GET /healthz`, `/readyz`, `/v1/alerts`, `/v1/alerts/{id}`, `/v1/alerts/{id}/{evidence,decision,surface}`, `POST /v1/events`, `POST /v1/alerts/{id}/surface-requests` | In-memory; outbound `/v1/{decisions,systemone,responses,chat/completions}`. |

---

## Engineering Design

### 1. Immutable KRW Account-Movement Ledger & Lock Ordering

[`bank/crates/core/src/shared/ledger/`](bank/crates/core/src/shared/ledger) is the only component that writes account balances, `ACCOUNT_TRANSACTION` rows, `TRANSFER` records, and `DAILY_ACCOUNT_TOTAL` rows. The immutable account-movement ledger records balanced transfer pairs and follows the N-5 reconciliation invariants. Ledger amounts are integers in Korean won (`NUMBER(15,0)`, 1 to 999,999,999,999 KRW).

```mermaid
sequenceDiagram
  autonumber
  participant C as Client / Generator
  participant B as Bank Handler
  participant Clk as Sim Clock Barrier
  participant O as Oracle 19c EE
  participant R as Outbox Relay
  participant M as MongoDB (bank_logs)

  C->>B: Money-moving request (idempotency key + payload)
  B->>Clk: Read business time once & pass operation barrier
  B->>O: INSERT INTO TRANSACTION_REQUEST (scope, key, request_hash)
  alt Duplicate idempotency key
    O-->>B: Unique constraint conflict -> wait & compare hash
    B-->>C: Return stored response (if hash matches) or 409 Conflict
  else New request
    B->>O: SELECT ... FOR UPDATE on accounts in ascending account_id order
    B->>O: Lock DAILY_ACCOUNT_TOTAL rows for business date
    B->>B: Validate status, ownership, balance, and limits
    alt Validation passes
      B->>O: Ledger writes TRANSFER, ACCOUNT_TRANSACTION, balances, daily totals
      B->>O: INSERT domain & request.completed events into OUTBOX and COMMIT
      B-->>C: 200 OK
    else Business rejection
      B->>O: Update TRANSACTION_REQUEST status = REJECTED + insert OUTBOX event and COMMIT
      B-->>C: Rejection response (zero balance change)
    end
  end
  R->>O: Read up to 500 undelivered OUTBOX rows in event_id order
  R->>M: Batch insert on _id = event_id (journaled write ack)
  R->>O: DELETE delivered rows from OUTBOX and COMMIT
```

- **Lock Ordering**: Operations affecting more than one in-bank account (`transfer`, `term_open`, `term_close`, `loan_disburse`, `loan_repay`) lock all affected accounts with `SELECT ... FOR UPDATE` in ascending `account_id` order in a single Oracle transaction.
- **Sign Rules (F-21)**:
  - Demand and term account balances represent money held; loan account balances represent principal owed.
  - `transfer`, `term_open`, and `term_close` between two in-bank accounts write two rows with equal and opposite amounts.
  - `loan_disburse` and `loan_repay` write two rows (on the demand account and loan account) with equal amounts and the same sign.
  - `card_payment` writes one row on the card's account with the negative KRW amount.

### 2. Plain Oracle SQL & Pure-Rust `oracledb` Session Pool

- **No ORM or Query Builder**: Every SQL statement lives in a separate `.sql` file under its feature's `sql/` directory (for example [`bank/crates/core/src/features/transfers/sql/`](bank/crates/core/src/features/transfers/sql)), is embedded at compile time, and executes with bind variables only. Each file header records the statement name, purpose, and expected access path for inspection via `EXPLAIN PLAN` / `DBMS_XPLAN.DISPLAY_CURSOR`.
- **Pure-Rust `oracledb` Adapter & FIFO Pool** ([`bank/crates/common/src/shared/db/`](bank/crates/common/src/shared/db)):
  - Uses Oracle's pure-Rust `oracledb` driver without Oracle Instant Client libraries in the container image.
  - Wraps the driver in an adapter-owned session pool that sets every session to `+09:00` (KST), assigns sessions to waiting requests in FIFO arrival order, and enforces bounded acquisition timeouts (returning a retryable `503` response when saturated).
- **Typed MyData Read Model & Snapshot Isolation** ([`bank/crates/service/src/features/mydata/`](bank/crates/service/src/features/mydata)):
  - `GET /mydata/v1/accounts` projects typed `Serialize` structs across all six product collections inside an Oracle `SET TRANSACTION READ ONLY` snapshot with guaranteed rollback cleanup and bounded async retry on `ORA-01466` after releasing the pooled session.
  - `READ ONLY` provides a consistent database snapshot, while Core movements and Service product finalization use separate transactions. MyData is eventually consistent across those writes: a committed Core movement can appear while the corresponding product intent is still pending. Retry or operator reconciliation settles that product state.
  - `GET /internal/v1/product-operations/pending` requires `X-Internal-Token` and lists redacted references, domain, age, and decision time. `POST /internal/v1/product-operations/reconcile` uses the same protection and accepts only `{"domain":"pension","reference":"<redacted reference>"}` to reconcile persisted intent against Core movement status. Unknown Core outcomes remain pending; legacy insurance intents stored only as hashes require a matching client retry. They never accept replacement accounts or amounts and never delete an operation merely because it is old. Domain-only pending-count and maximum-age metrics trigger a warning at five minutes.
- **SQL & Index Tuning** ([`scripts/dev/oracle-tune/`](scripts/dev/oracle-tune)):
  - Evaluated against a 20,000-customer, 3-simulated-year schema (`SALTATION_TUNE`) using Active Session History (ASH), session counters, and `ALLSTATS LAST` cursor plans.
  - Consolidated redundant per-request round trips, adjusted index column order for history pagination and daily close, removed unused indexes, and verified optimizer statistics on restored outbox workloads.

### 3. Transactional Outbox & Backpressure

- **Dedicated 4 GB Tablespace (F-36a)**: `OUTBOX` is stored in a dedicated Oracle tablespace with `autoextend` capped at 4 GB so an event backlog cannot consume ledger storage. If the tablespace is full, transactions that must emit an event fail and roll back with a retryable error rather than dropping events.
- **Batched Relay**: [`bank/crates/core/src/features/outbox_relay/`](bank/crates/core/src/features/outbox_relay) reads up to 500 rows in `event_id` order, inserts them in batches into MongoDB `bank_logs.events` with journaled acknowledgment. Retries use the same `_id = event_id`, so duplicate-key errors can be ignored before deleting delivered rows from Oracle.
- **Backpressure Watermarks**: During backfill, the generator pauses request dispatch and clock advance when undelivered events exceed **50,000** and resumes when the backlog drops below **10,000**. `scripts/dev/it-oracle.sh outbox-outage` tests this by stopping MongoDB for 120 seconds under load.

### 4. Simulated Business Clock & Day Rollover

- **Dual-Mode Clock** ([`bank/crates/core/src/shared/clock/`](bank/crates/core/src/shared/clock)): Business time is persisted in Oracle (`SIM_CLOCK`). Every operation reads business time once at the start of execution and records both `occurred_at` (business time) and `recorded_at` (system wall-clock time). No business time column uses a database default.
- **Clock Barrier**: In `backfill` mode, advancing the clock waits for in-flight operations to finish (up to 10 seconds) and blocks new operations until day rollover finishes. Switching to `live` mode is one-way and binds business time to wall-clock time.
- **Day Rollover Jobs** ([`bank/crates/core/src/shared/rollover/`](bank/crates/core/src/shared/rollover)): Crossing a business date runs registered rollover jobs in date order:
  1. **Term-Deposit Maturity**: Returns principal to the linked demand account and closes matured term accounts.
  2. **Dormancy**: Marks accounts with no customer-initiated transaction for 365 business days as `dormant` (and reactivates them on the next customer-initiated transaction), logging transitions in `ACCOUNT_STATUS_HISTORY`.
  3. **Daily Close** ([`bank/crates/core/src/features/daily_close/`](bank/crates/core/src/features/daily_close)): Checks that `opening_balance + sum(day_rows) == last_balance_after` per account and business date and that all `TRANSFER` rows satisfy F-21, writing results to `DAILY_CLOSE`.

### 5. Channels: Open Banking, ATM & Card Network

- **Mobile Open Banking (`/v2.0/**`)**: Follows KFTC v3.3.6 paths, field lengths (`aNS`, `N`, `AN`, character-counted Korean `AH(n)`), and response codes. Supports phone/password login (5-failure 30-minute lockout), SMS-outbox password reset, device tracking, payees, recipient inquiry, transfers, inbound counterparty deposits (`oob` scope), term deposits, and loans.
- **ATM Channel (`/atm/v1/**`)**: Generator-driven endpoints for seeded Korean ATM terminals with latitude/longitude coordinates. Enforces 3-failure PIN lockouts until the next business day, 3-minute sessions, and cash withdrawal limits (1,000,000 KRW per transaction, 6,000,000 KRW per day).
- **Card Network Channel (`/card/v1/authorize`)**: Authenticated with `card` client credentials. Converts foreign currencies at fixed integer rates (`KRW`, `USD` @ 1,300, `EUR` @ 1,400, `JPY` @ 900 per 100 yen, `CNY` @ 200), validates ISO 3166-1 alpha-2 country codes and 4-digit MCCs, and requires coordinates for `in_person` payments while rejecting them for `online` payments. Approved and declined authorizations are both recorded.

### 6. Request Outcomes & Rejected Attempts

- **`request.completed` Events**: Eligible API requests on the service listener write one `request.completed` outbox event with route template, HTTP status, response codes, and duration (recorded in the handler transaction for state changes or by middleware for reads and early rejections). Product movement RPCs atomically record `product.movement` with ledger posting; public product completion belongs to Service middleware, which records the final HTTP status, response codes, endpoint, and full handler duration (including HTTP 409 for rejected insurance movements). Core completion reconciliation uses a single monotonic 20-second deadline, with at most 15 seconds for the original call and bounded exponential backoff with jitter for probes. Only proven commitment suppresses Service completion; missing tracker state, failed probes, or deadline exhaustion remain `Unknown`, so Service records its actual error completion and emits `bank_core_completion_unknown_total{reason}` plus a structured warning carrying `request_id`. Outcome recording excludes `OPTIONS`, `/healthz`, `/metrics`, and `/internal/**`.
- **Rejected Money-Moving Attempts**: Rejected money-moving requests (`401`, `403`, locked credentials, wrong PIN, insufficient balance, limit exceeded, blocked/unknown card, idempotency conflict, or reused request ID) are recorded as rejected attempts in `TRANSACTION_REQUEST`. Rejections after a transfer claims its idempotency key, such as insufficient balance, keep the key and the response for replay.

---

## Fraud Scenarios (A–G), Personas & Ground Truth

[`generator/src/`](generator/src) drives four customer personas (**office worker**, **student**, **self-employed**, **elderly**) alongside fraud actors and benign lookalikes.

### Scenario Matrix

"Year" is the target instance count across a 365-day backfill for 20,000 customers at the default amplification factor (`20x`); "Live" is the minimum during a 24-hour live run.

| ID | Scenario | Generator Actions | Required Oracle & `bank_logs` Records | Year (365d) | Live (24h) |
|---|---|---|---|---:|---:|
| **A** | **Account Takeover** | Failed-login burst from a new device and foreign/unseen region; SMS password reset; login; payee registration; high-value transfer | `LOGIN_ATTEMPT` failures, `PASSWORD_RESET`, `DEVICE`, `PAYEE`, `TRANSFER`; `login.failed`, `password_reset.*`, `device.new`, `payee.added`, `request.completed` | 200 | 2 |
| **B** | **Voice-Phishing Victim** | Elderly-leaning victim on own device; early close of term deposit or loan disbursement; transfers to new payees (mule accounts **C**); large ATM withdrawals | `TRANSFER` (`term_close` / `loan_disburse`), `transfer` rows to **C** accounts, `atm_cash` rows, `ATM_SESSION`; `atm.*` events | 200 | 2 |
| **C** | **Money Mule Account** | New or dormant account receives transfers from **B** victims and external senders, followed by ATM withdrawals; shares device IDs or IPs with other mules | Inbound `transfer` & `inbound` rows, `atm_cash` rows, `ACCOUNT_STATUS_HISTORY` (`dormant` → `active`), shared `DEVICE` IDs | 100 accts | 2 |
| **D** | **Structuring** | Cash deposits split across ≥ 3 business days and ≥ 2 accounts, keeping daily cash-in per account between 9,000,000 and 9,999,999 KRW (below the 10M KRW threshold) | `atm_cash` rows, `DAILY_ACCOUNT_TOTAL` cash-in | 100 | 2 |
| **E** | **Velocity / Amount Anomaly** | Standalone burst of transfers or a single transfer far above the customer's baseline, without A–D or G patterns | `transfer` rows | 300 | 2 |
| **F** | **Time / Location Anomaly** | Standalone activity at hours the persona does not use or from an unusual/foreign region, without A–D or G patterns | `LOGIN_ATTEMPT`, `AUTH_SESSION` with region, `request.completed` events | 300 | 2 |
| **G** | **Card Misuse Abroad** | Foreign-currency card payments (`USD`, `EUR`, `JPY`, `CNY`) in person or online at unseen foreign merchants while the customer's sessions/ATM use within a 24h window are in Korea | `CARD_AUTHORIZATION` (approved & declined), `card_payment` rows, domestic `AUTH_SESSION` / `ATM_SESSION`; `card.authorized`, `card.declined` | 200 | 2 |
| **—** | **Benign Lookalikes** | Foreign travel, trip abroad with in-person card payments, foreign online shopping, new phone, one-off large purchase, shared household network | Overlaps with **A**, **E**, **F**, and **G** in amount, hour, and country | 2,000 | 7 |

In addition to A–G, `saltation-gen generator-mydata` drives MyData Tier 1/2 product fraud scenarios (**M1**: repeated health-insurance claims, **M2**: paired two-party auto-insurance claims, **M3**: installment opening followed by a MyData read, **M4**: investment trades/withdrawals plus a pension withdrawal) alongside normal product activity, with journal-backed recovery by rerunning with the same `--run-id` and pre-dispatch `truth.labels` recording. If an abrupt exit leaves an owner claim, confirm that the previous process has exited, read `owner` from the `truth.runs` document whose `_id` is the run ID and `kind` is `generator-mydata`, and pass that token as `--recover-exited-owner <OWNER>`.

### Ground-Truth Isolation

- **Separate Database Users**: The generator writes labels and run manifests to the MongoDB `truth` database using the `generator` user. The bank's MongoDB user (`bank`) is granted access only to `bank_logs`, and the generator has no Oracle credentials.
- **Pre-Request Journaling**: The scenario drivers persist recovery journal entries and one label per involved account or customer before dispatch. Labels are keyed by `(request_id, subject_type, subject_id)`. The quick-start `run-normal` command records labels before dispatch.
- **Dual-Account Labels**: A transfer from a **B** victim to a **C** mule account records label `B` on the sender's account and label `C` on the receiver's account under the same `request_id`.

---

## Repository Layout

Code is organized by feature (vertical slices) with one-way dependency rules (`app -> features -> shared`) enforced by automated checks.

```text
saltation/
├── contracts/                 # OpenAPI 3.1 specs, log/detect schemas, A2UI analyst catalog, code tables
│   ├── openapi/               # public.yaml, mydata.yaml, atm.yaml, card.yaml, admin.yaml, internal.yaml
│   ├── schemas/               # saltation.log/1 and detect/decision/surface schemas
│   ├── catalogs/              # A2UI v1.0 analyst surface catalog (analyst-v1.json)
│   └── codes/                 # Response codes, bank codes, ISO country & currency tables
├── bank/                      # Rust 5-member Cargo workspace (axum, tokio, oracledb, mongodb)
│   ├── migrations/            # Numbered plain-SQL Oracle migrations (0001..0031)
│   ├── crates/
│   │   ├── common/            # bank-common: Oracle pool, sql_stmt!, auth, telemetry, typed CoreOps DTOs
│   │   ├── core/              # bank-core: in-process LocalCoreOps, ledger, clock/rollover, outbox_relay, daily_close
│   │   ├── service/           # bank-service: public HTTP router, MyData read model, product orchestration
│   │   └── saltation-ids/     # Pure-Rust ONNX RandomForest scorer & FDS-IDS advisory correlator
│   ├── src/                   # Single-process `bank` binary composing bank-service + bank-core
│   └── tests/                 # Contract, pool, SQL access-plan, and Oracle integration tests
├── detect/                    # Rust HTTP detection, bounded decision/LLM gateway, A2UI v1.0 & supervisor
├── generator/                 # Rust synthetic traffic, fraud (A-G), and MyData (M1-M4) generator
├── loadtest/                  # Rust transfer load driver (N-1..N-3) & Oracle N-5 ledger verifier
├── pipelines/                 # Classic Spark/YARN DataFrame Bronze & Silver jobs (bank + security)
├── ml/                        # Offline Parquet-to-ONNX RandomForest baselines (fds-baseline, ids-baseline)
├── web/                       # TypeScript + React workspace (apps/mobile, apps/admin, packages/api-client, packages/a2ui)
├── infra/                     # Container and runtime configuration
│   ├── compose/               # Compose stack (classic.yml, classic-three.yml, security.yml, detect.yml)
│   ├── kafka/                 # Kafka KRaft topic & broker scripts
│   ├── hadoop/                # HDFS, YARN, Spark/Iceberg submit & Ivy config
│   ├── cloudflare/            # Cloudflare Tunnel & Workers (`sal-api.js`)
│   ├── security/              # Snort 3 passive NIDS config (`snort.lua`, `rules/local.rules`)
│   ├── oracle/                # Oracle 19c EE (19.19) ARM64 image build, setup SQL, smoke scripts
│   ├── mongo/                 # MongoDB init scripts (bank_logs and truth users)
│   ├── nginx/                 # Static SPA server config
│   ├── lab/                   # Native x86-64 VMware + Ansible playbooks (core + Classic 3-node)
│   └── observability/         # Alloy v1.10.1 (bank + Snort split), Loki, Prometheus, Grafana dashboards
├── scripts/                   # Repository policy, SQL formatter (`sql_fmt.py`), ops checks, CI runners
├── docs/                      # Reference docs (architecture/classic-deployment.md, dev-host.md, oci-classic-rollout.md, host-setup.md, detect-llm-evaluation.md)
├── intent.md                  # Product baseline: problem, outcomes, constraints, success criteria
├── spec.md                    # Product baseline: functional & non-functional specification
└── DECISIONS.md               # Material product and architecture decisions (Korean: DECISIONS.ko.md)
```

---

## Quick Start

Core build and test toolchains run in containers (`scripts/dev/ci-detect.sh` invokes host Cargo directly). The host requires **Docker** (with Compose and Buildx), **Git**, **Bash**, and **Python 3**. See [`docs/dev-host.md`](docs/dev-host.md) for host setup details.

### 1. Build the Oracle Database 19c EE Image

Build `saltation/oracle-ee:19.19` locally from the Oracle 19c installation zip downloaded under the OTN developer license:

```sh
ORACLE_ZIP=/path/to/LINUX.ARM64_1919000_db_home.zip infra/oracle/build.sh
infra/oracle/smoke.sh
```

### 2. Start the Compose Stack (`local` Profile)

```sh
cp infra/compose/.env.example infra/compose/.env    # replace placeholder values with local secrets
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile local up -d --build --wait
```

First-time database creation takes 10–20 minutes; subsequent starts reuse the existing volume.

Host loopback bindings (`infra/compose/compose.yml`, optional `detect.yml`, and local dev):

| Service | Host Loopback Address | Notes |
|---|---|---|
| **Mobile Web App** | `http://localhost:8088` | Thin customer SPA (`web/apps/mobile`); container `web` image serves mobile only |
| **Admin Triage UI** | `http://127.0.0.1:5174` | `@saltation/admin` Vite dev server (`EN/KO`, A2UI v1.0, proxies `/detect-api` to `:3001`) |
| **Detect A2UI Service** | `http://127.0.0.1:3001/healthz` | Optional `infra/compose/detect.yml` (`--profile detect`, mock providers by default) |
| **Bank Service Listener** | `http://127.0.0.1:8080/healthz` | Open Banking (`/v2.0/**`) & Admin (`/admin/v1/**`) API |
| **Bank Service Metrics** | `http://127.0.0.1:9100/metrics` | Configured via `BANK_METRICS_PUBLISH` (default `127.0.0.1:9100`) |
| **Grafana** | `http://127.0.0.1:3000` | `Saltation bank` & `Saltation security` dashboards, Loki, Prometheus |
| **Oracle Database 19c EE** | `127.0.0.1:1521` | Configured via `ORACLE_PUBLISH` (default `127.0.0.1:1521`) |
| **MongoDB** | `127.0.0.1:27017` | Configured via `MONGO_PUBLISH` (default `127.0.0.1:27017`) |

Loki and Prometheus are private to internal Docker networks.

### 3. Seed Data & Run the Generator

Set `SALTATION_SIM_TOKEN` and `SALTATION_INTERNAL_TOKEN` to distinct secrets in the Compose environment before starting generator workloads.

On the shared OCI host, use the [CPU budget preflight](docs/dev-host.md#oci-arm-resource-budget) before launching a tool.

A new database starts in `backfill` mode. Use the `generator` service (`tools` profile) to seed customers and counterparties, switch the clock to `live`, and generate transfers:

```sh
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator seed --customers 1000
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator seed-parties --counterparties 50
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator clock show
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator clock live
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm generator run-normal --minutes 10 --rate 5
```

---

## Verification & Checks

For an API-first walkthrough from a fresh clone, see the [agent testing guide](docs/agent-testing.md) and [Detect LLM & A2UI evaluation](docs/detect-llm-evaluation.md). Local `detect/` verification runs via `scripts/dev/ci-detect.sh gate` (not yet invoked directly in `repository.yml`).

Run the native commands listed in the [repository workflow](.github/workflows/repository.yml). When the trusted base (`scripts/oracle_pr_route.py`) classifies a change as documentation-only (qualifying files under `docs/`), CI omits product checks and still runs text policy, comment ratchet, repository tests, Rust boundary, and Oracle disclosure checks.

To run an individual integration suite against the reusable `saltation-it` test database:

```sh
scripts/dev/it-oracle.sh transfers
scripts/dev/it-oracle.sh outcomes
scripts/dev/it-oracle.sh outbox-outage
scripts/dev/it-oracle.sh e2e
```

---

## Delivery Roadmap

Delivery follows the stages in [`spec.md` § Delivery](spec.md). **Stages 1–6 are merged on `main`.**

| Stage | Scope | Deliverables | Status |
|---:|---|---|---|
| **1** | **Walking Skeleton (`product-init`)** | Root [`intent.md`](intent.md) & [`spec.md`](spec.md); Compose stack (`local` profile); core migrations; login, balance, history, transfer, outbox relay, initial mobile flow, basic generator | **Merged** |
| **2** | **Ledger & Products (API Server)** | Payees, recipient inquiry, limits, inbound deposits, term deposits, loans, password reset, devices, simulated clock & day rollover, daily close, request outcomes & rejected attempts | **Merged** (`#8`, `#9`) |
| **3** | **ATM Channel (API Server)** | `/atm/v1/**` endpoints, terminal coordinates, PIN credentials & lockouts, 3-minute sessions, cash deposit/withdrawal postings | **Merged** (`#11`) |
| **4** | **Card Channel (API Server)** | Debit card schema & seeding, `card` client tokens, `/card/v1/authorize` with fixed-rate FX conversion, MCCs, and merchant coordinates | **Merged** (`#16`, `#18`) |
| **5** | **Admin Interface (API Server)** | Analyst login (`/admin/v1/login`) and read-only lookup endpoints backing F-39 | **Merged** (`#19`) |
| **6** | **Generator Scenarios** | Personas, scenarios **A–G**, lookalikes, crash-recoverable truth journal & dual-subject labels, backfill clock & outbox hysteresis, run manifests | **Merged** (`#20`) |
| **—** | **Driver & Oracle Tuning** | Pure-Rust `oracledb` driver & FIFO session pool (`#13`), KST browser dates (`#12`), test speedups (`#14`, `#21`), Oracle SQL/index tuning (`#15`, `#17`, `#22`) | **Merged** |
| **—** | **MyData, IDS Pipeline & MLOps Simplification** | MyData Tier 1/2 domains & M1–M4 scenarios (`#110`–`#121`); Snort 3 passive IDS + Classic Spark/YARN Bronze/Silver + `saltation-ids` ONNX scorer (`#135`–`#136`); retired optional Rust platform, collapsed internal `bank-core` HTTP RPC into single-process modular monolith, and simplified `generator`/`loadtest` (`#137`–`#139`) | **Merged** |
| **7** | **Web UI** | Remaining F-38 mobile screens and full F-39 bank admin views; alert-triage A2UI app (`@saltation/admin` + `@saltation/a2ui`, EN/KO) merged (`#165`–`#168`) | **Partial** |
| **8** | **Operations** | Tooling shipped: Cloudflare Workers (`infra/cloudflare/workers/`), negative-test & retention scripts, Grafana dashboards, Rust `loadtest` driver. Pending acceptance: production Tunnel deployment, capped N-1..N-3 qualification, 365-day backfill + 24-hour live run | **Tooling Merged; Acceptance Pending** |
| **12** | **Detection & A2UI** | HTTP `detect/` (`saltation-ids`, decision/LLM gateways, A2UI v1.0, simulated supervisor, `detect.yml`) & eval docs (`#160`–`#164`, `#167`, `#169`–`#170`); Kafka consumer & persistent alerts planned | **Partial** |

---

## Development workflow

An explicit owner request authorizes its stated scope. Update root [intent.md](intent.md) and [spec.md](spec.md) when requirements change, and record material choices in [DECISIONS.md](DECISIONS.md). Include verification evidence and rollback steps in the pull request. The owner reviews and squash-merges after CI `summary` passes. Follow the [repository instructions](AGENTS.md) and [review policy](REVIEW.md).

---

## License

[MIT License](LICENSE). Oracle Database 19c Enterprise Edition installation binaries are not included in this repository and are used under the owner's developer license for personal portfolio development and demonstration.
