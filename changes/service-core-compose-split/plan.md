# Split Docker Compose bank into bank-core and bank service containers

## Summary

Switch the Docker Compose deployment (`infra/compose/compose.yml` and its Classic/Platform overlays) from the single-process `bank` container (`SALTATION_ROLE=all`) to two separate containers built from the same `saltation/bank:local` image:
- **`bank-core`** (`SALTATION_ROLE=core`): owns Oracle migrations, rollover scheduler, single outbox relay (Mongo/Kafka/Iggy), and the private `/core/v1/*` HTTP/JSON RPC listener on an isolated `core_rpc` network (zero published host ports).
- **`bank`** (`SALTATION_ROLE=service`): retains the `bank` service name and DNS alias (`8080`, `8081`, `9100`) so `web`, `generator`, `loadtest`, `prometheus`, and all browser/E2E tests keep their exact addresses while routing customer banking and clock-mutation traffic over `core_rpc` to `bank-core`.

Also include the PR #100 review follow-up in `bank/src/core_rpc/mod.rs` (holding the `ClockTicket` inside a detached `tokio::spawn` task on Core RPC mutation handlers so abrupt HTTP client cancellation cannot drop the ticket before an in-flight Oracle commit completes). Keep total CPU and memory limits equal to the existing single-container budget (`0.65 CPU / 512m` each = `1.30 CPU / 1g` in default Compose; `0.55 CPU / 512m` each = `1.10 CPU / 1g` in Classic). Rejected alternative: renaming the public service container to `bank-service` would break existing `web`, `generator`, `loadtest`, and harness URLs unnecessarily.

## Files and components that change

- `bank/src/core_rpc/mod.rs` wraps Core RPC mutation executions (`transfers_execute`, `payees_register`, `payees_delete`, `deposits_execute`, `loans_execute`) in `tokio::spawn(async move { let _ticket = ticket; ... }).await` so the `ClockTicket` stays held until the Oracle transaction commits or rolls back even if the HTTP client disconnects mid-request.
- `infra/compose/compose.yml`:
  - Adds private `core_rpc: {}` network.
  - Adds `bank-core` service (`image: saltation/bank:local`, `SALTATION_ROLE: core`, `SALTATION_CORE_RPC_ADDR: 0.0.0.0:8082`, `SALTATION_CORE_RPC_TOKEN: ${SALTATION_CORE_RPC_TOKEN:?}`, Oracle + Mongo + Iggy relay env vars, `networks: [data, core_rpc, obs]`, no published `ports`, healthcheck hitting `/core/v1/healthz` with `X-Core-Token`, limits `0.65 CPU / 512m`).
  - Updates `bank` service (`SALTATION_ROLE: service`, `SALTATION_CORE_RPC_URL: http://bank-core:8082`, `SALTATION_CORE_RPC_TOKEN: ${SALTATION_CORE_RPC_TOKEN:?}`, removes relay-only env vars, adds `core_rpc` network and `depends_on: bank-core: { condition: service_healthy }`, healthcheck `http://localhost:8080/readyz` or `/healthz`, limits `0.65 CPU / 512m`).
- `infra/compose/.env.example` documents `SALTATION_CORE_RPC_TOKEN=change-me-core-rpc`.
- `infra/compose/classic-bank.yml`, `infra/compose/classic-test.yml`, `infra/compose/platform.yml` attach Kafka/Iggy relay env vars and `classic_data` network to `bank-core` (the single outbox relay owner) and keep `bank` service image overrides consistent.
- `infra/compose/classic-limits.yml` splits `bank` (`1.10 / 1g`) into `bank-core` (`0.55 / 512m`) and `bank` (`0.55 / 512m`).
- `infra/observability/prometheus/prometheus.yml` scrapes both `bank:9100` and `bank-core:9100`.
- `scripts/dev/it-oracle.sh` ensures `SALTATION_CORE_RPC_TOKEN` is generated in `$env_file` (backfilling existing `$env_file` cleanly without recreating Oracle volumes), starts `bank-core` alongside `bank` where `--no-deps` is used (`observability` phase), and keeps `e2e`, `generator-*`, and `browser-dates` running against the two-container stack.
- `scripts/dev/check-classic-compose.sh` updates the Classic overlay network/Kafka assertions to verify `bank` (`edge`, `internal`, `obs`, `data`, `core_rpc`) and `bank-core` (`obs`, `data`, `core_rpc`, `classic_data`, `KAFKA_BOOTSTRAP_SERVERS=kafka:9092`, zero published ports).
- `scripts/ops/check_compose_budget.py` & `scripts/ops/test_compose_budget.py` include `bank-core` in `SERVER` and verify static Compose budgets across default, platform, and classic matrices.

## Order of work

1. Delegate implementation to `gpt-6.2-astra` (`low` effort) within `write_scope` (zero new Rust/Python/Shell comments).
2. Re-inspect diffs and run `scripts/dev/ci-rust.sh fmt` & `clippy`, `python3 -m unittest scripts/ops/test_check_compose_budget.py`, `python3 scripts/ops/check_compose_budget.py static`, and `docker compose` config validation.
3. Run focused Oracle E2E & observability checks (`it-oracle.sh observability`, `it-oracle.sh e2e`, `it-oracle.sh browser-dates`) against the real two-container (`bank-core` + `bank`) Compose stack on Mac mini (`SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result`).
4. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-compose-split --full` (29/29 checks), and run an independent read-only review with `gpt-6.2-astra` (`low`).

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-compose-split` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes (updating its `.evidence/mac-verification/compose.yml` to include `core_rpc` subnet `10.246.95.64/28`).
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

`compose-config`, `compose-classic-config`, `compose-budget`, `ops-compose-budget-tests`, `ops-observability`, `oracle-integration` (`observability`, `e2e`, `generator-*`, `listeners`), and `mobile-browser-dates` all execute against the real two-container (`bank-core` + `bank`) Docker Compose topology. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Ensure `bank-core` publishes zero host ports and sits on `core_rpc` (not `edge` or `internal`), ensuring `generator` cannot reach `bank-core:8082` directly. Ensure `bank-core` is built once (`saltation/bank:local`) and `bank` reuses the same image without duplicate builds. Ensure existing `.cache/saltation-it-*/env` files receive `SALTATION_CORE_RPC_TOKEN` automatically without wiping test Oracle volumes.

## Rollback or recovery

Revert the commit(s) on `change/service-core-compose-split` to restore single-container `bank` (`SALTATION_ROLE=all`). No Oracle schema migrations are changed.

## Open questions

None for the Docker Compose two-container split.
