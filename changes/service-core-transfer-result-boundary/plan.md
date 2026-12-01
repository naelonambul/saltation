# Separate the financial core for transfer results and transfer execution

## Summary

Continue the first-party bootcamp banking split along the Astra-recommended sequence across the entire transfers feature (`POST /v2.0/transfer/result` and `POST /v2.0/transfer/withdraw/fin_num`) in local commits on this branch. The transfers HTTP handler (`bank/src/features/transfers/mod.rs`) owns authentication, scope checks, wire validation, Open Banking response formatting, and replay HTTP mapping. The private transfers core (`bank/src/features/transfers/core.rs`) owns all customer-scoped Oracle reads, idempotency claim/replay/conflict resolution, account and daily-limit locking, ledger posting, outbox recording, and single-transaction commit. This establishes the slim-core money-movement boundary before later product domains (loans, insurance) and eventual service-process separation. Rejected alternative: placing transfer execution in a separate crate or process now would duplicate in-process session/clock coordination before the remaining core boundaries are settled.

## Files and components that change

- `bank/src/features/transfers/mod.rs` keeps `router()`, `WithdrawRequest`, `WithdrawRequest::hash()`, `ResultRequest`, authentication (`AuthCustomer`), `transfer` scope check, wire validation (`bank_tran_id`, `tran_dtime`, `transfer_purpose == "TR"`, `tran_amt` `1..=MAX_AMOUNT`, `req_list` `1..=25`), Open Banking JSON response assembly (`res_cnt`, `res_list`, `tran_no` injection, `404` fallback), `replay` HTTP/error mapping + `outcome::annotate`, and DB error mapping. Remove all direct SQL statements and Oracle session execution from `mod.rs`; delegate `result` to `core::read_results` and `withdraw` to `core::execute_transfer`. Keep the unit test `withdraw_hash_prevents_pipe_delimiter_collisions`.
- `bank/src/features/transfers/core.rs` owns all eight transfer SQL statements (`INSERT_REQUEST`, `FINISH_REQUEST`, `SELECT_STORED`, `SELECT_SENDER`, `SELECT_RECEIVER`, `SELECT_EXTERNAL`, `REGISTERED`, `SELECT_RESULT`), `C:<customer_id>` scope formatting, and Oracle row decoding. Expose `pub(super)` types (`StoredTransferResult { status, rsp_code, response_json }`, `TransferResultRecord { org_bank_tran_id, stored }`, `TransferCommand`, `TransferOutcome`, `TransferAttempt`) and operations (`read_results` and `execute_transfer` wrapping `outcome::run_with_deadlock_retry`). Preserve single-transaction atomicity (claim idempotency key, lock accounts in ascending ID order, check account status/daily limit/balance, `ledger::post`, `FINISH_REQUEST`, `outbox::record`, `s.commit()`), deadlock retry, exact rejection codes/messages, and exact stored/response JSON payloads.
- `bank/tests/transfers.rs` keeps the transfer-result assertions (owner hit `000`, unknown ID `404`, cross-customer isolation `404`) and all existing transfer execution, rejection, limit, idempotency, concurrency, and book-consistency tests.
- Keep the public and generator listener routes, OpenAPI contract, and all SQL files under `bank/src/features/transfers/sql/` byte-for-byte unchanged.

## Order of work

1. Phase 1 (committed at `fd905a7`): separated `POST /v2.0/transfer/result` into `core::read_results` and added cross-customer / unknown-ID assertions in `bank/tests/transfers.rs`.
2. Phase 2: delegate transfer-execution separation to `gpt-6.2-sol` (with a closed brief within `write_scope`): move `withdraw` execution (`attempt`, `reject`, `finish`, `bank_part`, `truncate`, SQL constants, and deadlock-retry wrapper) into `bank/src/features/transfers/core.rs`, unify `StoredTransferResult` (`status`, `rsp_code`, `response_json`) and `TransferResultRecord` across `read_results` and `execute_transfer`, and wire `withdraw` in `bank/src/features/transfers/mod.rs` to `core::execute_transfer`. Re-inspect the diff and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy`.
3. Reuse the dedicated Mac mini Compose project `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` with the task-local `.evidence/mac-verification/bin` wrapper and run `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result scripts/dev/it-oracle.sh transfers` (and `outcomes`).
4. Commit locally via `agent-git` (no push/PR per owner instruction), classify with `python3 scripts/oracle_pr_route.py --local-change service-core-transfer-result-boundary`, run `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result python3 scripts/repo.py verify --change service-core-transfer-result-boundary --full`, and run an independent read-only review against `REVIEW.md` and `origin/main`.

## Expected byproducts and cleanup

- The dedicated worktree `/Users/ckh/repos/saltation-service-core-transfer-result-boundary` holds source, local commits, and approval artifacts. Retain it while local work continues.
- Compose project `saltation-it-service-core-transfer-result` and its private state and Oracle/MongoDB test volumes support replay. The harness stops its containers at exit. Retain the stopped resources and test volumes; leave other projects and volumes in place.
- Keep verification logs and task-local ignored overrides in `.evidence/`. Credentials stay in the harness-managed private state.

## Tests and proof

The `transfers` integration suite (7 tests) verifies in-bank and external transfers, rejections (missing account, self-transfer, closed/non-demand account, daily limit, insufficient balance), 200-way concurrent idempotency, conflict detection, randomized two-way consistency, index tuning, and `/v2.0/transfer/result` owner/unknown/cross-customer isolation. `outcomes` verifies outcome coverage and replay annotation on `/v2.0/transfer/withdraw/fin_num` and `/v2.0/transfer/result`. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Preserve exact validation ordering in `withdraw` (scope → `bank_tran_id`/`tran_dtime` → `transfer_purpose` → `tran_amt` → DB execution), exact canonical request hash input order, ascending account lock order, `C:<customer_id>` scope binding, single-transaction commit of ledger + request outcome + outbox, and replay `outcome::annotate` fields. Compare all SQL files and `contracts/openapi/public.yaml` against `origin/main` to confirm zero unintended changes.

## Rollback or recovery

Revert the local commit(s) on `change/service-core-transfer-result-boundary` to restore the previous transfer handlers. There are no schema migrations in the change.

## Open questions

None for the transfer-execution slice.
