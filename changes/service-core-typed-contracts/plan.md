# Replace Open Banking wire JSON in financial cores and wire all five customer domains over Core HTTP/JSON RPC

## Summary

Continue the real TCP `service` ↔ `core` separation in local commits on this branch. After Phase 1 (typed domain contracts in `transfers`/`deposits`/`loans`, `f59c12a` + `80c4302`) and Phase 2 (`core_rpc` foundation + `accounts` over real TCP sockets, `97d6728`), Phase 3:
1. Hardens the `X-Core-Token` guard in `core_rpc/mod.rs` to reject empty configured tokens (`Some("")`) and empty client tokens.
2. Extends `bank/src/core_rpc/mod.rs` and `CoreClient` to cover the remaining four customer-facing financial domains: **`transfers`** (execute + result lookup), **`payees`** (recipient inquiry + CRUD), **`deposits`** (products + detail + identity + open/close), and **`loans`** (detail + open/repay).
3. Proves end-to-end two-listener TCP `service` → `core` RPC execution for transfers, payees, deposits, and loans in `bank/tests/transfers.rs` (including idempotent replay, conflict, duplicate payee 409, cross-customer isolation, and empty/missing/wrong `X-Core-Token` 401 rejection).

Once Phase 3 lands, all five customer-facing banking features (`accounts`, `payees`, `transfers`, `deposits`, `loans`) run end-to-end over real TCP HTTP/JSON RPC between a `service` listener and a `core` listener, ready for `main.rs` dual-mode startup and Compose split. Rejected alternative: wiring only transfers now and deferring payees/deposits/loans would require repeated RPC envelope edits across the same `core_rpc/mod.rs`.

## Files and components that change

- `bank/src/shared/context/mod.rs` adds `serde::Serialize, serde::Deserialize` to `Listener` and `RequestContext` so RPC commands carry verified request context cleanly.
- `bank/src/core_rpc/mod.rs`:
  - Reject empty `core_rpc_token` (`!expected.is_empty()`) on every `/core/v1/*` route and reject empty token in `CoreClient::new`.
  - Add private RPC routes and `CoreClient` methods for:
    - `/core/v1/transfers/execute`, `/core/v1/transfers/results`
    - `/core/v1/payees/inquire`, `/core/v1/payees/register` (mapping `PAYEE_ACTIVE_UK` -> `409 Conflict` so service preserves `409 DUPLICATE_REQUEST`), `/core/v1/payees/list`, `/core/v1/payees/delete`
    - `/core/v1/deposits/products`, `/core/v1/deposits/detail`, `/core/v1/deposits/identity`, `/core/v1/deposits/execute`
    - `/core/v1/loans/detail`, `/core/v1/loans/execute`
- `bank/src/features/transfers/{core.rs,mod.rs}`, `bank/src/features/payees/{core.rs,mod.rs}`, `bank/src/features/deposits/{core.rs,mod.rs}`, `bank/src/features/loans/{core.rs,mod.rs}`:
  - Add `Serialize`/`Deserialize` and `pub(crate)` visibility to their core command/result structs and functions (`pub(crate) mod core;`).
  - Dispatch through `state.core_client` when `Some`, preserving direct in-process `core::*` fallback when `None`.
- `bank/tests/accounts.rs` extends the token check to verify empty `core_rpc_token` (`Some("")`) is rejected with `401`.
- `bank/tests/transfers.rs` adds a real two-listener TCP integration test (`customer_mutations_work_over_core_rpc`) exercising recipient inquiry, payee register/duplicate 409/list/delete, in-bank transfer + replay + conflict + `/v2.0/transfer/result` (owner/cross-customer), term-deposit products/open/detail/close, and loan open/detail/repay across real `service` and `core` TCP listeners.
- Keep all SQL files, OpenAPI contracts, and existing listener routes byte-for-byte unchanged.

## Order of work

1. Phases 1–2 (committed at `f59c12a`, `80c4302`, `97d6728`): typed core contracts, `core_rpc` foundation, and `accounts` over real TCP sockets (29/29 checks passing).
2. Phase 3: delegate to `gpt-6.2-sol` (within `write_scope`, zero new comments): add serde derives on `RequestContext`/`Listener` + 4 feature cores, harden `X-Core-Token` against empty strings, wire `transfers`/`payees`/`deposits`/`loans` through `core_rpc`, and add the real two-listener TCP tests.
3. Re-inspect diffs and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh fmt` and `clippy`.
4. Run `scripts/dev/it-oracle.sh accounts`, `transfers`, `payees`, `deposits`, `loans`, and `outcomes` in `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result`.
5. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-typed-contracts --full`, and run an independent read-only review.
6. Phase 4 (review hardening before checkpoint PR): delegate to `gpt-6.2-astra` (`low` effort) within `write_scope` to (a) return and merge `statement_count` and `slowest_statement` (`Cow<'static, str>`) on ALL read and mutation Core RPC responses (`bank/src/shared/db/mod.rs`, `bank/src/shared/telemetry/mod.rs`, `bank/src/core_rpc/mod.rs`, and read callers in `accounts`/`payees`/`transfers`/`deposits`/`loans`), and (b) add `POST /core/v1/requests/completed` (O(1) `transaction_request` PK lookup via `bank/src/core_rpc/sql/select_completed.sql`) so `CoreClient::mutate` reconciles ambiguous transport/timeout failures before returning, preventing duplicate `request.completed` events when Core already committed. Add regression assertions in `bank/tests/transfers.rs`, run `fmt` + `clippy` + `repo.py verify --full`, push via `agent-gh`, and open the checkpoint PR.

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-typed-contracts` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

The `accounts` (7 tests), `transfers` (8 tests including `customer_mutations_work_over_core_rpc`), `payees`, `deposits`, `loans`, and `outcomes` suites verify all five customer domains both in-process and over real TCP HTTP/JSON `service` → `core` RPC. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Preserve `PAYEE_ACTIVE_UK` -> `409 DUPLICATE_REQUEST` across the RPC boundary (returning a dedicated typed `RegisterPayeeOutcome::Duplicate` or HTTP `409` from `/core/v1/payees/register`), preserve idempotent replay & conflict handling on `transfers`/`deposits`/`loans`, preserve empty-token `401` rejection, and keep `/core/v1/*` absent from `8080`/`8081`. Compare all SQL files and `contracts/openapi/public.yaml` against `origin/main`.

## Rollback or recovery

Revert the Phase 3 local commit on `change/service-core-typed-contracts`. There are no schema migrations or Cargo dependency changes.

## Open questions

None for Phase 3.
