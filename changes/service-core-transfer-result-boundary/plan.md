# Separate the financial core for transfers, account inquiries, and payees

## Summary

Continue the first-party bootcamp banking split along the Astra-recommended sequence across all Open Banking customer inquiry, payee, and transfer routes in local commits on this branch. After completing `POST /v2.0/transfer/result` (Phase 1) and `POST /v2.0/transfer/withdraw/fin_num` (Phase 2), Phase 3 finishes the remaining direct Oracle reads/writes in `bank/src/features/accounts/mod.rs` (`/v2.0/user/me` and `/v2.0/account/list`) and `bank/src/features/payees/mod.rs` (`/v2.0/inquiry/receive` and `/v2.0/ext/payees`). Once Phase 3 lands, the HTTP handlers for `accounts`, `payees`, and `transfers` contain zero SQL or Oracle session calls and communicate exclusively through their private `core.rs` boundaries, preparing the slim-core boundary for product-domain delegation (loans, insurance) and eventual service-process separation. Rejected alternative: creating a top-level shared core crate or separate process before finishing the remaining feature boundaries would duplicate in-process session/clock coordination prematurely.

## Files and components that change

- `bank/src/features/transfers/mod.rs`, `bank/src/features/transfers/core.rs`, `bank/tests/transfers.rs` (Phases 1–2, already committed at `fd905a7` and `fd71fa5`): transfer result lookup and transfer execution separated into `transfers/core.rs`, with cross-customer and unknown-ID integration coverage.
- `bank/src/features/accounts/mod.rs` removes `SELECT_USER`, `SELECT_ACCOUNTS`, `AccountRow`, and `load_accounts` (and unused `SqlStmt`/`sql_stmt` imports). Keep `router()`, scope checks (`login` / `inquiry`), `account_json` formatting, `user_me`, `account_list`, `balance`, and `transaction_list` HTTP handling; call `core::read_customer_accounts`.
- `bank/src/features/accounts/core.rs` adds `SELECT_USER`, `SELECT_ACCOUNTS`, `CustomerAccounts`, `AccountSummary`, and `read_customer_accounts(db, stats, customer_id)` preserving the single-lease Oracle read (`SELECT_USER` then `SELECT_ACCOUNTS`) and private row decoding.
- `bank/src/features/payees/mod.rs` keeps `router()`, authentication (`AuthCustomer`), wire validation (`valid_recipient`, `bank_tran_id`, `tran_dtime`, `tran_amt`, `alias` length `<= 40`), Open Banking JSON response formatting (`payee`, `rejection_body`), and error mapping (including `PAYEE_ACTIVE_UK` -> `409 DUPLICATE_REQUEST`). Remove all direct SQL statements, `Session`, and `outbox` calls; delegate to `payees/core.rs`.
- `bank/src/features/payees/core.rs` (new file) owns all six payee SQL statements (`SELECT_INTERNAL`, `SELECT_EXTERNAL`, `INSERT_PAYEE`, `LIST_PAYEES`, `SELECT_PAYEE`, `DELETE_PAYEE`), recipient resolution (`resolve` for in-bank demand accounts vs external counterparties), payee registration/listing/deletion, outbox recording (`payee.registered`, `payee.deleted`, `request.completed`), and single-transaction commits. Preserve `C`-free customer-ID scoping (`who.customer_id`) and exact error/outbox payloads.
- Keep all SQL files, OpenAPI contracts, and listener routes byte-for-byte unchanged.

## Order of work

1. Phase 1 (committed at `fd905a7`): separated `POST /v2.0/transfer/result` into `transfers/core.rs` and added cross-customer / unknown-ID assertions in `bank/tests/transfers.rs`.
2. Phase 2 (committed at `fd71fa5`): separated `POST /v2.0/transfer/withdraw/fin_num` into `transfers/core.rs` and verified 29/29 checks.
3. Phase 3: delegate `accounts` (`/v2.0/user/me`, `/v2.0/account/list`) and `payees` (`/v2.0/inquiry/receive`, `/v2.0/ext/payees`) core separation to `gpt-6.2-sol` (within `write_scope`). Re-inspect the diff and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy`.
4. Reuse the dedicated Mac mini Compose project `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` with `.evidence/mac-verification/bin` and run `scripts/dev/it-oracle.sh accounts` and `scripts/dev/it-oracle.sh payees`.
5. Commit locally via `agent-git` (no push/PR per owner instruction), run `python3 scripts/repo.py verify --change service-core-transfer-result-boundary --full`, and run an independent read-only review against `REVIEW.md` and `origin/main`.

## Expected byproducts and cleanup

- The dedicated worktree `/Users/ckh/repos/saltation-service-core-transfer-result-boundary` holds source, local commits, and approval artifacts. Retain it while local work continues.
- Compose project `saltation-it-service-core-transfer-result` and its private state and Oracle/MongoDB test volumes support replay. The harness stops its containers at exit. Retain the stopped resources and test volumes; leave other projects and volumes in place.
- Keep verification logs and task-local ignored overrides in `.evidence/`. Credentials stay in the harness-managed private state.

## Tests and proof

The `accounts` (6 tests), `payees`, `transfers` (7 tests), and `outcomes` (3 tests) suites verify `/v2.0/user/me`, `/v2.0/account/list`, balance, history, recipient inquiry, payee CRUD + duplicate conflict + outbox events, and transfers. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Preserve exact `PAYEE_ACTIVE_UK` unique-constraint conflict mapping (`409 DUPLICATE_REQUEST`), `resolve` rejection codes (`403` closed/non-demand vs `404` missing), `CHANNEL = "MOBILE"` on payee outbox events, `customer_id` scoping on all account/payee queries, and exact JSON response fields. Compare all SQL files and `contracts/openapi/public.yaml` against `origin/main` to confirm zero unintended changes.

## Rollback or recovery

Revert the Phase 3 local commit on `change/service-core-transfer-result-boundary` to restore the previous `accounts` list and `payees` handlers. There are no schema migrations in the change.

## Open questions

None for Phase 3.
