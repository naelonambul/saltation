# Add core and service runtime roles with two-process integration proof

## Summary

Enable physical two-process execution (`SALTATION_ROLE=core` and `SALTATION_ROLE=service`, alongside default `all`) in `bank/src/main.rs` so the single compiled binary can run as an isolated `core` process (migrations, rollover scheduler, single outbox relay, private `/core/v1/*` RPC listener, metrics) and a separate `service` process (public `8080`, generator `8081`, metrics `9100`, `CoreClient` RPC dispatch, Core-aware `/readyz`) without breaking any existing single-process Compose or test path. Prove real two-OS-process execution end-to-end against Oracle in `bank/tests/listeners.rs`. Rejected alternative: splitting into two separate Cargo crates before proving two-OS-process startup, readiness, and end-to-end flows would duplicate build/Docker plumbing before validating process boundaries.

## Files and components that change

- `bank/src/main.rs` parses `SALTATION_ROLE` (`all` default, `core`, `service`; fail fast on any other value):
  - `all`: unchanged behavior (migrations, rollover jobs + live scheduler, outbox relay, `8080`/`8081`/`9100`).
  - `core`: runs `db.migrate()`, registers rollover jobs, initializes `Clock`, runs `clock.catch_up()`, spawns `clock.spawn_live_scheduler()`, spawns the single `outbox_relay`, requires non-empty `SALTATION_CORE_RPC_TOKEN`, and serves ONLY `core_rpc::router(state)` on `SALTATION_CORE_RPC_ADDR` (default `0.0.0.0:8082`) plus `metrics_router` on `SALTATION_METRICS_ADDR` (default `0.0.0.0:9100`). Does NOT bind `8080` or `8081`.
  - `service`: skips `db.migrate()`, `clock.catch_up()`, `clock.spawn_live_scheduler()`, and `outbox_relay`; initializes `Clock` with an empty `Registry` for read-only business-time reads; requires non-empty `SALTATION_CORE_RPC_URL` and `SALTATION_CORE_RPC_TOKEN`, constructs `CoreClient::new(url, token)`, sets `state.core_client = Some(client)`, and serves `public_router` (`8080`), `generator_router` (`8081`), and `metrics_router` (`9100`).
- `bank/src/core_rpc/mod.rs` adds `pub async fn healthz(&self) -> Result<(), DbError>` on `CoreClient` (calling `GET /core/v1/healthz` with `X-Core-Token`) so `service` readiness checks can verify Core availability.
- `bank/src/app.rs` updates `/readyz` so that when `state.core_client` is `Some(client)`, `/readyz` verifies BOTH Oracle DB readiness and `client.healthz().await` (returning `503` if Core is unreachable).
- `bank/tests/listeners.rs` adds an integration test `core_and_service_processes_run_end_to_end` that spawns two real `bank` OS child processes (`CARGO_BIN_EXE_bank`) with RAII cleanup guards (`SALTATION_ROLE=core` on ephemeral loopback ports and `SALTATION_ROLE=service` on ephemeral loopback ports pointing at `core`), verifies:
  - `core` serves `/core/v1/healthz` (`200` with token, `401` without token),
  - `service` reports `/readyz` `200` while `core` is up,
  - real end-to-end customer flows (seed -> login -> `user/me` -> `account/list` -> `balance` -> `payee` register -> `transfer` -> `transfer/result` -> `transaction_list` -> `deposit` open/close -> `loan` open/repay) succeed across the two OS processes,
  - stopping the `core` child process causes `service` `/readyz` to transition to `503`.
- Keep all SQL files, OpenAPI contracts, and `infra/compose/compose.yml` unchanged in this slice (Compose/VMware rollout follows once two-OS-process runtime is proven).

## Order of work

1. Delegate implementation to `gpt-6.2-astra` (`low` effort) within `write_scope` (zero new Rust comments).
2. Re-inspect diffs and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh fmt` and `clippy`.
3. Run `scripts/dev/it-oracle.sh listeners` in `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` to prove both existing listener tests and the new two-OS-process end-to-end test.
4. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-process-modes --full`, and run an independent read-only review against `REVIEW.md` and `origin/main`.
5. Phase 2 (review hardening): route generator clock mutations (`/internal/v1/clock/set`, `/internal/v1/clock/advance`, `/internal/v1/clock/live`) through `CoreClient` (`/core/v1/clock/{set,advance,live}`) when `state.core_client` is `Some`, make Service's `Clock` strictly read-only (`Clock::init_readonly` in `bank/src/shared/clock/mod.rs` so `Clock::enter()` never runs local `catch_up()` and reads authoritative DB clock state), fix `/readyz` in `bank/src/app.rs` to report `{"oracle": "ok", "core": "unavailable"}` on Core outage, and extend `core_and_service_processes_run_end_to_end` in `bank/tests/listeners.rs` to advance across a KST date boundary and verify Core rollover execution plus `/readyz` body. Delegate to `gpt-6.2-astra` (`low`), verify `fmt` + `clippy` + `it-oracle.sh listeners` + `backfill` + `repo.py verify --full`, and re-review with `gpt-6.2-astra` (`low`).
6. Phase 3 (F-26 cross-process rollover barrier): have every Core RPC read and mutation handler in `bank/src/core_rpc/mod.rs` acquire `state.clock.enter().await` (Core's authoritative read/write barrier) before touching Oracle, and reject any mutation whose `now` falls on or before `ticket.rolled_through` (`StatusCode::SERVICE_UNAVAILABLE`) so Core can never close a day while a Core mutation is in flight and stale pre-rollover requests can never book against a closed day. Extend `core_and_service_processes_run_end_to_end` in `bank/tests/listeners.rs` to test concurrent Service mutation + Core advance (zero daily-close mismatches) and stale closed-date rejection (`503`). Delegate to `gpt-6.2-astra` (`low`), verify `fmt` + `clippy` + `repo.py verify --full` (29/29), re-review with `gpt-6.2-astra` (`low`), push via `agent-gh`, and open PR.

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-process-modes` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes.
- Spawned `bank` child processes in `bank/tests/listeners.rs` use an RAII drop guard (`kill` + `wait`) and temporary log directories cleaned up on drop.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

`it-oracle.sh listeners` verifies existing public/generator listener isolation plus `core_and_service_processes_run_end_to_end` across two real OS `bank` child processes (including `/readyz` degradation to `503` when `core` stops). Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Ensure `service` never runs migrations, live rollover scheduler, or outbox relay so single-writer invariants are preserved. Ensure `core` fails fast if `SALTATION_CORE_RPC_TOKEN` is missing/empty and `service` fails fast if `SALTATION_CORE_RPC_URL` or `SALTATION_CORE_RPC_TOKEN` is missing/empty. Ensure child processes in tests always use `127.0.0.1:<ephemeral_port>`, isolated temp `SALTATION_LOG_DIR`, and RAII `Drop` cleanup so no orphan processes remain on failure.

## Rollback or recovery

Revert the local commit(s) on `change/service-core-process-modes`. Default `SALTATION_ROLE=all` preserves existing single-process behavior.

## Open questions

None for runtime roles and two-process proof.
