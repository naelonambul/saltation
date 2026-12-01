# Replace Open Banking wire JSON in financial cores with typed domain records

## Summary

Prepare the single-process logical cores for physical `service` ↔ `core` process separation (Astra Step 2, simplified per the owner's decision that no legacy stored-row compatibility is needed). Remove Open Banking wire-format JSON assembly, `axum::http::StatusCode`, account masking (`fields::mask_account`), string-formatted amounts, and Korean HTTP messages from `transfers/core.rs`, `deposits/core.rs`, and `loans/core.rs`. Each financial core stores and returns `serde`-serializable typed domain snapshots (`TransferSnapshot`, `DepositDetail`, `LoanDetail`, and typed domain rejection enums) in `transaction_request.response_json`, while the HTTP service modules (`mod.rs`) own 100% of Open Banking JSON rendering, HTTP status mapping, and Korean messages. Rejected alternative: keeping Open Banking wire JSON inside `core.rs` with a dual legacy reader would couple the future `core` RPC service to external API wire formats and add unused migration complexity.

## Files and components that change

- `bank/src/features/transfers/core.rs` removes `StatusCode`, `bank_part`, `fields::mask_account`, Korean error strings, and Open Banking `Value` response building. Define `Serialize`/`Deserialize` domain types (`TransferRejectionReason`, `TransferCompletedSnapshot`, `TransferStoredOutcome`) persisted directly in `transaction_request.response_json` and returned by `execute_transfer` and `read_results`. Keep all SQL, `C:<customer_id>` idempotency, locking, ledger posting, `outbox::record` (preserving exact outbox event payloads/codes/messages), and single-transaction commit behavior intact.
- `bank/src/features/transfers/mod.rs` renders Open Banking JSON (`bank_part`, masked account numbers, string `wd_limit_remain_amt`, `tran_no` injection, `404` fallback), HTTP `StatusCode`, `rsp_code`, Korean messages, and `outcome::annotate` from the typed `core::TransferStoredOutcome`.
- `bank/src/features/deposits/core.rs` removes `StatusCode`, `fields::mask_account`, Open Banking `Value` detail/response building, and Korean HTTP strings from return/stored values. Define `Serialize`/`Deserialize` domain types (`ProductCatalogItem`, `DepositDetail`, `DepositRejectionReason`, `DepositStoredOutcome`) returned by `read_products`, `read_detail`, and `execute` (open/close). Keep `MaturityJob`, `read_identity`, all 16 SQL statements, locking, ledger posting, outbox recording, and single-transaction commits intact.
- `bank/src/features/deposits/mod.rs` renders Open Banking / extension JSON (`products`, `detail`, `open`, `close`), HTTP `StatusCode`, `rsp_code`, Korean messages, and `outcome::annotate` from the typed core records.
- `bank/src/features/loans/core.rs` removes `StatusCode`, `fields::mask_account`, Open Banking `Value` detail/response building, and Korean HTTP strings from return/stored values. Define `Serialize`/`Deserialize` domain types (`LoanDetail`, `LoanRejectionReason`, `LoanStoredOutcome`) returned by `read_detail` and `execute` (open/repay). Keep all 12 SQL statements, linked-account locking, guards, full-repayment closure, ledger posting, outbox recording, and single-transaction commits intact.
- `bank/src/features/loans/mod.rs` renders Open Banking / extension JSON (`detail`, `open`, `repay`), HTTP `StatusCode`, `rsp_code`, Korean messages, and `outcome::annotate` from the typed core records.
- Keep all SQL files, OpenAPI contracts, listener routes, and external HTTP response bytes unchanged.

## Order of work

1. Delegate Unit 1 (`transfers/{core.rs,mod.rs}`) to `gpt-6.2-sol`, then Unit 2 (`deposits/{core.rs,mod.rs}` and `loans/{core.rs,mod.rs}`) to `gpt-6.2-sol` (both strictly within `write_scope`, zero comments in new/edited lines).
2. Re-inspect diffs to confirm zero `StatusCode` / `mask_account` / Open Banking wire JSON in all five `core.rs` modules and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy`.
3. Reuse the stopped Mac mini Compose project `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` (with task-local `.evidence/mac-verification/bin` wrapper) and run `it-oracle.sh transfers`, `deposits`, `loans`, and `outcomes`.
4. Commit locally via `agent-git` (continuing local-commit workflow until the next owner push checkpoint), run `python3 scripts/repo.py verify --change service-core-typed-contracts --full`, and run an independent read-only review against `REVIEW.md` and `origin/main`.

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-typed-contracts` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` (subnet `10.246.95.0/26`) and its private Oracle/MongoDB volumes to avoid exhausting Docker subnets on Mac mini.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

The `transfers` (7 tests), `deposits`, `loans` (4 tests), and `outcomes` (3 tests) suites verify all Open Banking response contracts, idempotent replay responses, conflict handling, rejection status/codes/messages, `outcome::annotate` metadata, and outbox events. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Preserve exact HTTP status codes, `rsp_code`, `bank_rsp_code`, Korean messages, masked account formats, `outcome::annotate` (`account_no`, `request_type`, `replayed`), and outbox `request.completed` payloads (including `http_status` and `reason` inside outbox events so FDS/observability contracts remain 100% identical). Compare all SQL files and `contracts/openapi/public.yaml` against `origin/main`.

## Rollback or recovery

Revert the local commit(s) on `change/service-core-typed-contracts`. There are no schema migrations in the change.

## Open questions

None for typed core contracts.
