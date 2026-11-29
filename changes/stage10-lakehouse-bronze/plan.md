# Implementation Plan

## Summary

Implement Stage 10 of the approved baseline (`spec.md` Stage 10, F-36, N-7, N-9, N-10), incorporating all pre-approval findings from `gpt-6.2-sol` (`medium`):

1. **OCI ARM64 Lakehouse & Bronze Sink overlay (`infra/compose/platform.yml`, `infra/compose/iggy-connect/`, `infra/compose/.env.example`, `docs/dev-host.md`):**
   - Extend `infra/compose/platform.yml` (`profiles: [platform]`) with strict network isolation (`lakehouse` private network + `catalog_db` internal network; `iggy-connect` joins only `data` for Iggy and `lakehouse` for Lakekeeper/RustFS; `catalog-pg` is never published on any host port; `iggy-connect` HTTP API disabled and never published):
     - `rustfs` (`rustfs/rustfs:1.0.7`, UID `10001:10001`, `tmpfs: [/tmp]`, S3 object-storage mode only with built-in S3 Tables disabled, `RUSTFS_ENABLE_SCANNER: "false"`, loopback-only `:9000` S3 API / `:9001` console kept off edge/tunnel routes, named volumes `rustfsdata:/data` and `rustfslogs:/logs`, `0.20 vCPU / 384m`, network `lakehouse`).
     - `catalog-pg` (`postgres:18-alpine`, dedicated Lakekeeper PostgreSQL catalog store, named volume `catalogpgdata:/var/lib/postgresql` per PostgreSQL 18 image layout, TCP/pg_isready healthcheck, `0.15 vCPU / 256m`, network `catalog_db` only).
     - `lakekeeper-migrate` (`quay.io/lakekeeper/catalog:v0.15.1`, `command: ["migrate"]`, `restart: "no"`, depends on `catalog-pg: service_healthy`, stable `LAKEKEEPER__PG_ENCRYPTION_KEY`, `0.10 vCPU / 256m`, network `catalog_db`).
     - `lakekeeper` (`quay.io/lakekeeper/catalog:v0.15.1`, `command: ["serve"]`, depends on `lakekeeper-migrate: service_completed_successfully`, `LAKEKEEPER__LISTEN_PORT: "8181"`, `LAKEKEEPER__METRICS__PORT: "9102"`, `LAKEKEEPER__BASE_URI: http://lakekeeper:8181`, loopback-only `:8181:8181` kept off edge/tunnel routes, `0.15 vCPU / 256m`, networks `lakehouse` and `catalog_db`).
     - `iggy-connect` (built from `infra/compose/iggy-connect/Dockerfile` pinning `apache/iggy` tag `server-0.9.0` with its Rust `1.98.0` toolchain, locked `cargo build --release --locked --bin iggy-connectors` and `cargo build --release --locked -p iggy_connector_iceberg_sink --lib` for `amd64`/`arm64`, `IGGY_CONNECTORS_CONFIG_PATH`, direct-child TOML directory, absolute `.so` path, HTTP API disabled, `[[streams]]` JSON + stable consumer group + initial offset policy, `[plugin_config]` REST/S3 keys including `store_path_style_access = true`, `cap_drop: [ALL]`, `no-new-privileges: true`, `ulimits.memlock: -1`, default seccomp unless OCI smoke proves `seccomp:unconfined` is required for `io_uring`, `0.20 vCPU / 384m`, networks `data` and `lakehouse`).
   - **N-7 4.00 vCPU & Memory Budget:** Rebudget `platform.yml` overlay (`oracle 0.95`, `mongo 0.35`, `bank 0.75`, `web 0.05`, `alloy 0.05`, `loki 0.10`, `prometheus 0.10`, `grafana 0.10` → `SERVER 2.45 vCPU`; `PLATFORM 0.90 vCPU`; `lakekeeper-migrate 0.10 vCPU`; `CONNECTOR_RESERVATION 0.15 vCPU`; overlay `generator`/`loadtest 0.40 vCPU`):
     - Steady without driver: `3.50 vCPU`, `15,032,385,536` bytes.
     - Steady with either overlay driver: `3.90 vCPU`, `15,837,691,904` bytes.
     - Worst-case including `lakekeeper-migrate` overlap + either overlay driver: **`4.00 vCPU`**, `16,106,127,360` bytes (within `PLATFORM_MEMORY_CAP = 16_500_000_000` bytes and OCI 24 GB RAM).
   - Document the serialized OCI launch, bootstrap, N-9 `saltation_` volume accounting (`rustfsdata`, `rustfslogs`, `catalogpgdata` in 70 GB cap / 56 GB alert), Bronze reconciliation/replay before Iggy's 7-day retention expires (retaining Phase 1 Dual-Sink because upstream `iggy-connectors` `0.5.0` auto-commits on plugin error), and rollback runbook in `docs/dev-host.md`.
2. **Idempotent Lakehouse Bootstrap CLI (`scripts/ops/bootstrap_lakehouse.py`, `scripts/ops/test_bootstrap_lakehouse.py`, `checks.json`):**
   - Pure Python 3 standard-library CLI (zero third-party deps, zero comments) using verified AWS SigV4 signing (`hmac` + `hashlib`), redirects disabled, to idempotently:
     1. Create RustFS S3 bucket (`saltation-lake`) and on `409` verify bucket ownership/reachability (`HEAD`/`BucketAlreadyOwnedByYou`), failing on foreign bucket or error.
     2. Bootstrap Lakekeeper (`POST /management/v1/bootstrap`), verifying already-bootstrapped state on conflict.
     3. Register `saltation` Iceberg warehouse (`path-style-access: true`, `sts-enabled: false`, `flavor: s3-compat`), and on conflict verify existing warehouse configuration matches intended bucket/endpoint (failing on drift).
     4. Discover the catalog prefix via `GET /catalog/v1/config?warehouse=saltation`, create `bronze` namespace (verifying existence on conflict), and create Iceberg table `bronze.raw_bank_events` with schema preserving the complete `saltation.log/1` envelope (`schema`, `event_id`, `event_type`, `occurred_at`, `recorded_at`, `request_id`, `session_id`, `channel`, `payload` as stringified JSON, and `raw_json` as the verbatim `saltation.log/1` JSON string), verifying existing table schema on conflict and failing on drift.
   - Update `bank/src/features/outbox_relay/iggy.rs` (and `bank/tests/outbox.rs`) so Iggy messages serialize a Bronze-compatible JSON object with stringified `payload` and verbatim `raw_json` matching `bronze.raw_bank_events` for upstream `iggy_connector_iceberg_sink` `0.5.0` `arrow_json` decoding, while keeping MongoDB `bank_logs.events` completely unchanged.
   - Register `ops-lakehouse-bootstrap` check in `checks.json` (`group: "python"`).
3. **N-7 Compose Budget Extension (`scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`):**
   - Extend `PLATFORM = ("iggy", "rustfs", "catalog-pg", "lakekeeper", "iggy-connect")`, `PLATFORM_INIT = ("lakekeeper-migrate",)`, and `PLATFORM_MEMORY_CAP = 16_500_000_000`.
   - Validate `lakekeeper-migrate` (`profiles == ["platform"]`, `restart == "no"`, `lakekeeper` depends on `lakekeeper-migrate` `service_completed_successfully`), recognize `lakekeeper-migrate` as a valid platform member in `runtime_phase`, and enforce `<= 4.00 vCPU` across steady, migration-overlap, and overlay-driver phases while rejecting core-only driver launches (`0.65 vCPU`) against an active platform.
4. **x86-64 Native `win-vmware-lab` Playbook (`infra/lab/ansible/lakehouse.yml`, `infra/lab/README.md`):**
   - Add a Docker-free Ansible playbook with two plays: (a) `hosts: lake` installing `rustfs 1.0.7` (S3 object storage only), `postgresql 16` bound to `127.0.0.1`, `lakekeeper v0.15.1` (`LAKEKEEPER__METRICS__PORT=9102`, stable encryption key, `no_log: true`, root-owned `0640` env files), systemd units, and running `bootstrap_lakehouse.py`; (b) `hosts: iggy` configuring `/etc/iggy/connectors.toml`, `/etc/iggy/sinks/iceberg.toml` (HTTP API disabled), and `iggy-connectors.service` (`LimitMEMLOCK=infinity`) using `/usr/local/lib/iggy/libiggy_connector_iceberg_sink.so`.
   - Document `lake` inventory group, secret keys, firewall/listener restrictions, and Bronze smoke steps in `infra/lab/README.md`.

## Files and components that change

- `bank/src/features/outbox_relay/iggy.rs`, `bank/tests/outbox.rs`: normalize Iggy-published `saltation.log/1` events so `payload` is stringified JSON and `raw_json` carries the verbatim envelope for `iggy_connector_iceberg_sink` `0.5.0` `arrow_json` compatibility (leaving MongoDB `bank_logs.events` unchanged).
- `infra/compose/platform.yml`, `infra/compose/.env.example`: Stage 10 Lakehouse + `iggy-connect` services, isolated networks (`lakehouse`, `catalog_db`), named volumes, and N-7 overlay limits (`<= 4.00 vCPU` even with migration overlap).
- `infra/compose/iggy-connect/Dockerfile`, `infra/compose/iggy-connect/config.toml`, `infra/compose/iggy-connect/sinks/iceberg.toml`: multi-arch (`amd64`/`arm64`) pinned `server-0.9.0` (`Rust 1.98.0`) `iggy-connectors` + `libiggy_connector_iceberg_sink.so` image and Iceberg Bronze sink config.
- `scripts/ops/bootstrap_lakehouse.py`, `scripts/ops/test_bootstrap_lakehouse.py`: stdlib-only idempotent RustFS + Lakekeeper + warehouse + `bronze.raw_bank_events` table bootstrap CLI and mock HTTP unit tests (including drift rejection, SigV4 verification, and partial-failure rerun).
- `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`: static and runtime N-7 validation for all Stage 10 platform services, `lakekeeper-migrate` dependency & overlap accounting, and explicit `--platform` driver preflight.
- `checks.json`: register `ops-lakehouse-bootstrap` check (`group: "python"`).
- `infra/lab/ansible/lakehouse.yml`, `infra/lab/README.md`: Docker-free x86-64 Lakehouse + `iggy-connectors` deployment playbook and documentation.
- `docs/dev-host.md`: serialized OCI launch, bootstrap, N-9 volume accounting, Bronze reconciliation/replay, and rollback runbook.

## Order of work (delegated to `gpt-6.2-sol` medium workers, verified by coordinator)

1. **Unit 1 — Idempotent Lakehouse Bootstrap CLI & `checks.json`**
   - Files: `scripts/ops/bootstrap_lakehouse.py`, `scripts/ops/test_bootstrap_lakehouse.py`, `checks.json`.
   - Proof: `python3 -m unittest scripts/ops/test_bootstrap_lakehouse.py -v` and `python3 scripts/tests/run.py` (`comment-ratchet` + `control-plane`).
2. **Unit 2 — OCI `platform.yml`, `iggy-connect` Image/Config, `.env.example`, N-7 Budget Checker, and `docs/dev-host.md`**
   - Files: `infra/compose/platform.yml`, `infra/compose/.env.example`, `infra/compose/iggy-connect/**`, `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`, `docs/dev-host.md`.
   - Proof: `python3 -m unittest scripts/ops/test_compose_budget.py -v`, `docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env.example --profile local --profile platform config -q`, and `python3 scripts/ops/check_compose_budget.py static`.
3. **Unit 3 — x86-64 Native `infra/lab/ansible/lakehouse.yml` and `infra/lab/README.md`**
   - Files: `infra/lab/ansible/lakehouse.yml`, `infra/lab/README.md`.
   - Proof: YAML parse + Ansible syntax check and `python3 scripts/repo.py status --change stage10-lakehouse-bronze`.
4. **Unit 4 — Live OCI ARM64 Bronze Smoke, Persistence/Recovery Proof, Full Verification (`repo.py verify --full`), and Final Review (`changes/stage10-lakehouse-bronze/review.md`)**
   - Proof: On OCI ARM64 (with isolated smoke ports/credentials/project and verified idle host), build `iggy-connect` (`amd64`/`arm64` verified), start Lakehouse + `iggy` + `iggy-connect`, run `bootstrap_lakehouse.py` twice (verifying idempotency and table schema), drive events through Iggy → `iggy-connect` → Lakekeeper → RustFS, verify `bronze.raw_bank_events` readback and container-recreation persistence on the same volumes, verify interruption/recovery behavior, tear down smoke-owned resources cleanly, run `python3 scripts/repo.py verify --change stage10-lakehouse-bronze --full` under Python 3.13, obtain `gpt-6.2-sol` (`medium`) review, commit `changes/stage10-lakehouse-bronze/review.md`, and verify the resulting PR head.

## Expected byproducts and cleanup

- `.evidence/<run-id>/`: verification evidence generated by `python3 scripts/repo.py verify`. Ignored by Git; **retain** until after PR merge.
- Temporary OCI Bronze smoke containers/volumes: use a dedicated project name, non-colliding loopback ports, and isolated volumes; tear down strictly smoke-owned resources (`down -v --remove-orphans`) immediately after capture, leaving `cloudflared-oci-vpc` and existing volumes untouched.

## Tests and proof

- **Bootstrap unit tests (`scripts/ops/test_bootstrap_lakehouse.py`):** SigV4 signing verification, `GET /catalog/v1/config?warehouse=saltation` prefix discovery, idempotent rerun across all 4 steps, conflict drift rejection (foreign bucket, mismatched warehouse endpoint, drifted table schema), partial-failure retry, and redirect/4xx/5xx error propagation.
- **Budget tests (`scripts/ops/test_compose_budget.py`):** Static & runtime matrices covering all 5 steady-state platform services + `lakekeeper-migrate` (`service_completed_successfully` dependency check + overlap budget `<= 4.00 vCPU`), explicit `--platform` driver preflight, and rejection of core-only driver launch (`0.65 vCPU`) against an active platform.
- **Live OCI ARM64 Bronze smoke:** Proves `iggy-connect` loads `libiggy_connector_iceberg_sink.so`, appends `saltation.log/1` events into `bronze.raw_bank_events` on RustFS + Lakekeeper, survives container recreation on persistent volumes, and cleanly cleans up.
- **Repository gates:** `python3 scripts/repo.py status --change stage10-lakehouse-bronze` and `python3 scripts/repo.py verify --change stage10-lakehouse-bronze --full` (Python 3.13, 0 failed/blocked/not-run).

## Risks and mitigations

- **Upstream `iggy-connectors` `0.5.0` auto-commit on plugin error:**
  - *Mitigation:* Retain Phase 1 Dual-Sink (MongoDB `bank_logs` + Iggy) throughout Stage 10; document `event_id` reconciliation between MongoDB and Bronze and replay from Iggy within its 7-day rolling window (Stage 11 `silver` deduplicates by `event_id`).
- **Pre-existing table requirement & heterogeneous `payload` JSON:**
  - *Mitigation:* `bootstrap_lakehouse.py` creates and validates `bronze.raw_bank_events` before `iggy-connect` starts, preserving the full `saltation.log/1` envelope without dropping event-specific payload fields.
- **PostgreSQL 18 volume layout & Lakekeeper `LAKEKEEPER__METRICS__PORT`:**
  - *Mitigation:* Mount `catalogpgdata:/var/lib/postgresql` (PostgreSQL 18 default) and set `LAKEKEEPER__METRICS__PORT=9102` in both OCI and native Ansible deployments.
- **Comment ratchet (`comment-ratchet` check):**
  - *Mitigation:* Zero comments in all new/edited `.py` files.

## Rollback or recovery

- Removing `-f infra/compose/platform.yml` reverts OCI Compose to the core 8-service stack without touching `saltation_oradata` or `saltation_mongodata`.
- Full code rollback is a standard `git revert` of the squash commit.

## Open questions

- None blocking Stage 10. (`Sail` batch ETL `bronze → silver → gold_dw → ai_ready` arrives in Stage 11.)
