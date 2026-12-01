# Replace Open Banking wire JSON in financial cores and add Core HTTP/JSON RPC foundation

## Summary

Prepare and prove the real TCP `service` ↔ `core` boundary in local commits on this branch. Phase 1 (committed at `f59c12a` and `80c4302`) removed Open Banking wire JSON, `StatusCode`, account masking, and Korean HTTP messages from `transfers/core.rs`, `deposits/core.rs`, and `loans/core.rs`, replacing them with `serde` typed domain records. Phase 2 introduces the private internal Core RPC layer (`bank/src/core_rpc/mod.rs`, using the already-present `reqwest` crate — zero new dependencies) and proves real TCP HTTP/JSON `service` → `core` communication for `accounts` (`/v2.0/user/me`, `/v2.0/account/list`, `/v2.0/account/balance/fin_num`, `/v2.0/account/transaction_list/fin_num`) with a real two-listener TCP integration test in `bank/tests/accounts.rs`. Rejected alternative: introducing gRPC/protobuf or Oracle `DBMS_LOCK` SYSDBA grants before proving the HTTP/JSON RPC envelope on read paths would add toolchain and Oracle setup churn prematurely.

## Files and components that change

- `bank/src/features/transfers/{core.rs,mod.rs}`, `bank/src/features/deposits/{core.rs,mod.rs}`, `bank/src/features/loans/{core.rs,mod.rs}` (Phase 1, already committed at `f59c12a` and `80c4302`).
- `bank/src/features/accounts/core.rs` adds `Serialize`/`Deserialize` derives to its typed request/response structs (`AccountSummary`, `CustomerAccounts`, `AccountBalance`, `HistoryDirection`, `HistoryOrder`, `HistoryRead`, `HistoryPage`, `HistoryTransaction`) and widens their visibility to `pub(crate)` so `core_rpc` can serve and transport them over internal HTTP/JSON without duplicating DTOs.
- `bank/src/core_rpc/mod.rs` (new file) defines:
  - `pub fn router() -> Router<AppState>` serving internal Core RPC routes (`/core/v1/healthz`, `/core/v1/accounts/list`, `/core/v1/accounts/balance`, `/core/v1/accounts/history`) authenticated by an internal shared bearer/token header (`X-Core-Token`) configured on `CoreRpcAuth`.
  - `pub struct CoreClient` (backed by `reqwest::Client`) with `read_customer_accounts`, `read_balance`, and `read_history` methods propagating `X-Core-Token` and `X-Request-Id`, mapping transport/busy errors cleanly to `DbError`.
- `bank/src/lib.rs` exports `pub mod core_rpc;`.
- `bank/src/app.rs` adds `pub core_client: Option<crate::core_rpc::CoreClient>` and `pub core_rpc_token: Option<String>` to `AppState`, initializing both to `None` in the five existing `AppState { ... }` struct literals (`bank/src/main.rs`, `bank/tests/common/mod.rs`, `bank/tests/listeners.rs`, `bank/tests/driver_bench.rs`, `bank/tests/backfill.rs`) so all existing in-process tests and single-binary startup stay unchanged.
- `bank/src/features/accounts/mod.rs` dispatches `user_me`, `account_list`, `balance`, and `transaction_list` through `state.core_client` when `Some`, falling back to direct in-process `core::*` when `None`.
- `bank/tests/accounts.rs` adds a real two-listener TCP test (`accounts_work_over_core_rpc`) binding `core_rpc::router()` on `127.0.0.1:0` and a `service` router (`AppState` with `core_client: Some(...)`) on `127.0.0.1:0`, proving `/v2.0/user/me`, `/v2.0/account/list`, `/v2.0/account/balance/fin_num`, `/v2.0/account/transaction_list/fin_num`, cross-customer `404` rejection, and invalid-token rejection on `/core/v1/*` all work over real TCP HTTP/JSON.
- Keep all SQL files, OpenAPI contracts, and existing listener routes byte-for-byte unchanged.

## Order of work

1. Phase 1 (committed at `f59c12a` and `80c4302`): typed domain contracts in `transfers`, `deposits`, and `loans`, plus review fixes (12-digit `tran_amt` limit and HTTP-layer product rejection code mapping).
2. Phase 2: delegate `core_rpc` + `accounts` RPC dispatch + two-listener TCP integration test to `gpt-6.2-sol` (within `write_scope`, zero new comments).
3. Re-inspect the diff and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh fmt` and `clippy`.
4. Run `scripts/dev/it-oracle.sh accounts` in `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` to prove both existing in-process tests and the new real two-listener TCP `service` → `core` RPC test.
5. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-typed-contracts --full`, and run an independent read-only review.

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-typed-contracts` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

The `accounts` integration suite (6 existing tests + new `accounts_work_over_core_rpc` two-listener TCP test) verifies both in-process and real TCP HTTP/JSON `service` → `core` execution, OpenAPI contract conformance, pagination, cross-customer isolation, and internal RPC token enforcement. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Ensure `core_rpc::router()` rejects missing or mismatched `X-Core-Token` with `401`, never binds on public `8080` or generator `8081`, and preserves `customer_id` scoping inside `accounts/core.rs`. Ensure `CoreClient` maps HTTP 503/timeout to `DbError::Busy` and other errors to `DbError::Config`/`DbError::Query` cleanly without leaking secrets.

## Rollback or recovery

Revert the Phase 2 local commit on `change/service-core-typed-contracts`. There are no schema migrations or Cargo dependency changes.

## Open questions

None for Phase 2.
