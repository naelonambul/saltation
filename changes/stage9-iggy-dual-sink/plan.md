# Implementation Plan

## Summary

Implement Stage 9 of the approved baseline (`spec.md` F-36, N-7, N-10):

1. **Phase 1 Dual-Sink outbox relay in `bank`:** Extend `bank/src/features/outbox_relay/` with an optional pure-Rust Apache Iggy HTTP publisher (`iggy.rs` via `reqwest` + `rustls-tls`, zero C dependencies, `#![forbid(unsafe_code)]`). When `IGGY_HTTP_URL` is configured, each 500-event batch read from Oracle `OUTBOX` is delivered to MongoDB `bank_logs.events` (preserving existing journaled insert + duplicate-key `11000` idempotency) **and** published as raw `saltation.log/1` JSON payloads to Apache Iggy (`IGGY_STREAM` / `IGGY_TOPIC`) before deleting the delivered rows from Oracle `OUTBOX`. When `IGGY_HTTP_URL` is unset, the relay continues operating in MongoDB-only mode so existing core CI and local workflows remain unaffected.
2. **OCI ARM64 Docker Compose streaming service (`infra/compose/platform.yml`):** Add the layered downstream Compose file defining `iggy` (`apache/iggy:0.9.0`, `cpus: 0.25`, `memory: 512m`, loopback-only ports `:3001` HTTP and `:8090` TCP to avoid colliding with Grafana `:3000`, `IGGY_PATH`, `IGGY_NODE_ADVERTISED_ADDRESS=iggy`, `ulimits.memlock: -1`, and `seccomp:unconfined` with `cap_drop: [ALL]` + `no-new-privileges: true` so `io_uring` works on OCI Docker) and rebudgeting `bank` (`1.15` vCPU) and `generator`/`loadtest` (`0.55` vCPU) in the overlay so any active core + platform + single-driver + connector combination stays within N-7's 4.00 vCPU cap. Extend `scripts/ops/check_compose_budget.py` and `scripts/ops/test_compose_budget.py` to validate both the core matrix and the merged core + `platform.yml` matrix. Pass optional `IGGY_*` env vars to `bank` in `infra/compose/compose.yml` (empty by default so core-only `compose-budget` and `oracle-integration` stay green).
3. **x86-64 native `win-vmware-lab` streaming playbook (`infra/lab/ansible/iggy.yml`):** Add a Docker-free Ansible playbook targeting a dedicated `iggy` VM group (following broker isolation best practice, separate from storage/compute nodes) to build `apache/iggy` `server-0.9.0` (`iggy-server`, `iggy-connectors`, `libiggy_connector_iceberg_sink.so`), configure `iggy-server.service` (`LimitMEMLOCK=infinity`, `IGGY_PATH`, `IGGY_NODE_ADVERTISED_ADDRESS`), and verify `/ping`.

## Files and components that change

- `bank/Cargo.toml`, `bank/Cargo.lock`: add `reqwest` (`default-features = false`, features `["json", "rustls-tls"]`) for pure-Rust Iggy HTTP API calls.
- `bank/src/features/outbox_relay/iggy.rs`: new module implementing `IggyConfig` (including finite N-9 rolling-window retention `IGGY_MESSAGE_EXPIRY_SECS` default 7 days and `IGGY_MAX_TOPIC_SIZE_BYTES` default 2 GiB, rejecting `0`), `IggySink` (JWT login with single automatic re-auth on `401`, idempotent stream/topic creation treating `409`/already-exists as ok, `404` topology re-ensure on broker restart, balanced 500-message batch publish strictly accepting only `200`/`201`/`204`), and unit tests against an in-process `axum` mock server.
- `bank/src/features/outbox_relay/mod.rs`: add `RelayError::Iggy`, `relay_once_with_sink(db, events, iggy, delete)`, `run_with_iggy(db, mongo_uri, iggy_sink)`, and Prometheus counters `bank_outbox_iggy_delivered_total` and `bank_outbox_iggy_errors_total`, while keeping `relay_once` and `run` backwards-compatible.
- `bank/src/main.rs`: parse optional `IGGY_HTTP_URL`, `IGGY_USERNAME` (default `iggy`), `IGGY_PASSWORD`, `IGGY_STREAM` (default `saltation`), `IGGY_TOPIC` (default `bank_events`), `IGGY_PARTITIONS` (default `4`), `IGGY_MESSAGE_EXPIRY_SECS`, `IGGY_MAX_TOPIC_SIZE_BYTES`, construct `IggySink::new` fail-fast before spawning `outbox_relay::run_with_iggy`.
- `bank/tests/outbox.rs`: add an integration test proving dual-sink delivery to both MongoDB and a mock Iggy HTTP endpoint, including simulated Iggy outage followed by recovery with zero duplicate MongoDB rows and full Oracle `OUTBOX` drain.
- `infra/compose/compose.yml`, `infra/compose/platform.yml`, `infra/compose/.env.example`, `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`: wire optional `IGGY_*` env vars into `bank`, add the N-7-budgeted `platform.yml` `iggy` service + overlay CPU rebudgeting, validate both core and merged core+platform matrices in `check_compose_budget.py`, and document placeholder `IGGY_*` entries in `.env.example`.
- `infra/lab/ansible/iggy.yml`, `infra/lab/README.md`: add the Docker-free x86-64 Ansible playbook for the dedicated `iggy` VM and document its usage alongside the existing 5-VM core lab.

## Order of work

1. **Add `reqwest` dependency and implement `bank/src/features/outbox_relay/iggy.rs`**
   - Files: `bank/Cargo.toml`, `bank/Cargo.lock`, `bank/src/features/outbox_relay/iggy.rs`, `bank/src/features/outbox_relay/mod.rs`.
   - Proof: `scripts/dev/ci-rust.sh test` (runs new in-process mock HTTP unit tests for login, stream/topic ensure, batch publish, `401` token refresh, and failure propagation).
2. **Wire Dual-Sink relay into `bank/src/main.rs` and extend `bank/tests/outbox.rs`**
   - Files: `bank/src/main.rs`, `bank/src/features/outbox_relay/mod.rs`, `bank/tests/outbox.rs`.
   - Proof: `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy && scripts/dev/ci-rust.sh test`.
3. **Add OCI ARM64 `infra/compose/platform.yml` and optional `bank` env wiring**
   - Files: `infra/compose/compose.yml`, `infra/compose/platform.yml`, `infra/compose/.env.example`.
   - Proof: `docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env.example --profile local --profile platform config -q && python3 scripts/ops/check_compose_budget.py static`.
4. **Add x86-64 native `infra/lab/ansible/iggy.yml` and update `infra/lab/README.md`**
   - Files: `infra/lab/ansible/iggy.yml`, `infra/lab/README.md`.
   - Proof: `python3 -c "import yaml; yaml.safe_load(open('infra/lab/ansible/iggy.yml'))"` and `python3 scripts/repo.py status --change stage9-iggy-dual-sink`.
5. **Run full verification (`repo.py verify --change stage9-iggy-dual-sink --full`) and independent review**
   - Proof: `python3 scripts/repo.py verify --change stage9-iggy-dual-sink --full` (all routed checks pass; no `failed` or `blocked`).

## Expected byproducts and cleanup

- `.evidence/<run-id>/`: verification evidence generated by `python3 scripts/repo.py verify`. Ignored by Git; **retain** until after PR merge for `review.md` citations.
- Docker build cache / local `saltation/bank:local` image created by `scripts/dev/ci-rust.sh` and `oracle-integration`: owned by local Docker daemon; **retain** cache volumes (`saltation-cargo-*`), remove no shared images/volumes.
- Temporary OCI/lab verification containers (if any live end-to-end dual-sink smoke is run on OCI): must use an isolated temporary Compose project or `--profile platform` stopped cleanly after verification; remove temporary smoke containers/volumes immediately after capture.

## Tests and proof

- **Unit tests (`bank`):** In-process `axum` mock Iggy HTTP server testing: (a) initial login + idempotent stream/topic creation (`200` and `409`), (b) 500-event batch publish with base64-encoded `saltation.log/1` JSON payloads, (c) automatic re-login once on `401 Unauthorized`, and (d) error return on `5xx`/connection refusal without swallowing failures.
- **Integration tests (`bank/tests/outbox.rs`):** Existing MongoDB-only crash-recovery test stays green; new dual-sink test proves that when Iggy rejects a batch, Oracle `OUTBOX` rows are NOT deleted, and on retry MongoDB ignores duplicate `_id` (`11000`) while Iggy receives the batch and Oracle `OUTBOX` drains to `0`.
- **Compose & budget checks:** `compose-config`, `compose-budget` (`check_compose_budget.py static`), `ops-compose-budget-tests`, plus layered `compose.yml` + `platform.yml` config validation.
- **Repository gates:** `python3 scripts/repo.py status --change stage9-iggy-dual-sink` and `python3 scripts/repo.py verify --change stage9-iggy-dual-sink --full` (including `rust-fmt`, `rust-clippy`, `rust-unit`, `control-plane`, `comment-ratchet`).

## Risks and mitigations

- **Riskiest step — Dual-Sink partial failure (MongoDB succeeds, Iggy fails):**
  - *Challenge:* If MongoDB inserts a 500-event batch and Iggy then returns an error or times out, deleting `OUTBOX` rows would lose events from Iggy; keeping `OUTBOX` rows means MongoDB will see the same batch again on retry.
  - *Mitigation:* Never delete `OUTBOX` rows until **both** MongoDB and Iggy acknowledge the batch. On retry, MongoDB's existing `insert_many(ordered: false)` with `_id = event_id` and duplicate-key `11000` filtering makes re-delivery to MongoDB a safe no-op, while Iggy receives the batch (at-least-once delivery; downstream Iceberg `silver` deduplicates by `event_id` per `spec.md`).
- **OCI Docker `io_uring` seccomp block (`apache/iggy:0.9.0`):**
  - *Mitigation:* Verified during pre-packet OCI ARM64 spike — configure `security_opt: [seccomp:unconfined, no-new-privileges:true]`, `cap_drop: [ALL]`, `ulimits.memlock: -1`, `IGGY_PATH`, and `IGGY_NODE_ADVERTISED_ADDRESS=iggy` in `platform.yml`.
- **Port collision with Grafana (`:3000`):**
  - *Mitigation:* Publish Iggy HTTP on `127.0.0.1:3001:3000` (overridable via `IGGY_HTTP_PUBLISH`) on the host while keeping internal Docker network address `http://iggy:3000`.
- **Comment ratchet & `unsafe_code = "forbid"`:**
  - *Mitigation:* Write zero comments in new Rust code and use pure-Rust `reqwest` with `rustls-tls` (no OpenSSL/C bindings).

## Rollback or recovery

- Unsetting `IGGY_HTTP_URL` immediately reverts `bank` to MongoDB-only outbox delivery with zero schema or data migration rollback needed.
- Removing `platform.yml` from the `docker compose -f ...` invocation stops Apache Iggy without touching `saltation_oradata` or `saltation_mongodata`.
- Full code rollback is a standard `git revert` of the squash commit.

## Open questions

- None blocking Stage 9. (`iggy-connect` + `libiggy_connector_iceberg_sink.so` + `RustFS` + `Lakekeeper` arrive in Stage 10.)
