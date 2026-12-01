# Separate the financial core for transfers, accounts, payees, deposits, and loans

## Summary

Continue the first-party bootcamp banking split along the Astra-recommended sequence across all customer-facing banking features in local commits on this branch. After separating `transfers` (Phases 1–2) and `accounts` + `payees` (Phase 3), Phase 4 separates `bank/src/features/deposits/mod.rs` (`/v2.0/ext/products`, `/v2.0/ext/deposits`, `/v2.0/ext/deposits/{id}`, `/v2.0/ext/deposits/{id}/close`, `/internal/v1/deposits/{id}/identity`, and `MaturityJob`) and `bank/src/features/loans/mod.rs` (`/v2.0/ext/loans`, `/v2.0/ext/loans/{id}`, `/v2.0/ext/loans/{id}/repay`) into their private `core.rs` modules. Once Phase 4 lands, all five customer-facing banking HTTP modules (`accounts`, `payees`, `transfers`, `deposits`, `loans`) contain zero direct SQL or Oracle session calls, establishing the complete single-process logical boundary needed before unifying the slim core and splitting out the service process. Rejected alternative: merging deposits/loans into a single shared product module now would conflate distinct SQL namespaces and maturity/repayment lifecycles before process extraction.

## Files and components that change

- `bank/src/features/transfers/{mod.rs,core.rs}`, `bank/tests/transfers.rs`, `bank/src/features/accounts/{mod.rs,core.rs}`, `bank/src/features/payees/{mod.rs,core.rs}` (Phases 1–3, already committed at `fd905a7`, `fd71fa5`, `d51fb9d`).
- `bank/src/features/deposits/mod.rs` keeps `router()`, `identity_router()`, `pub use self::core::MaturityJob;`, HTTP authentication/scope/input validation (`open`, `close`, `read`, `products`, `identity`), canonical request hashing, Open Banking / extension JSON response formatting, `replay` HTTP/error mapping + `outcome::annotate`, and DB error mapping. Remove all 16 SQL constants, `Session`, `ledger`, `outbox`, `MaturityJob` implementation, and Oracle execution from `mod.rs`; delegate to `deposits/core.rs`.
- `bank/src/features/deposits/core.rs` (new file) owns all 16 deposit SQL statements, `MaturityJob`, product catalog & deposit detail/identity reads, idempotent open/close execution (`outcome::run_with_deadlock_retry`), ascending account locking, balance/term checks, `ledger::post`, `FINISH_REQUEST`, `outbox::record`, and single-transaction commits. Preserve exact HTTP status/rsp_code/bank_rsp_code/message/JSON/outbox behavior.
- `bank/src/features/loans/mod.rs` keeps `router()`, HTTP authentication/scope/input validation (`open`, `repay`, `read`), canonical request hashing, JSON response formatting, `replay` HTTP/error mapping + `outcome::annotate`, and DB error mapping. Remove all 12 SQL constants, `Session`, `ledger`, `outbox`, and Oracle execution from `mod.rs`; delegate to `loans/core.rs`.
- `bank/src/features/loans/core.rs` (new file) owns all 12 loan SQL statements, loan detail reads, idempotent disbursement (`open`) and repayment (`repay`) execution (`outcome::run_with_deadlock_retry`), linked+loan account locking, over-repayment/insufficient-balance checks, closing on full repayment, `ledger::post`, `FINISH_REQUEST`, `outbox::record`, and single-transaction commits. Preserve exact HTTP status/rsp_code/bank_rsp_code/message/JSON/outbox behavior.
- Keep all SQL files, OpenAPI contracts, and listener routes byte-for-byte unchanged.

## Order of work

1. Phases 1–3 (committed at `fd905a7`, `fd71fa5`, `d51fb9d`): separated `transfers`, `accounts`, and `payees` into `core.rs`, verified 29/29 checks, reviewed `VERDICT: clean`.
2. Phase 4: delegate `deposits` and `loans` core separation to `gpt-6.2-sol` (within `write_scope`). Re-inspect the diff and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy`.
3. Reuse `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` with `.evidence/mac-verification/bin` and run `scripts/dev/it-oracle.sh deposits` and `scripts/dev/it-oracle.sh loans`.
4. Commit locally via `agent-git` (no push/PR per owner instruction), run `python3 scripts/repo.py verify --change service-core-transfer-result-boundary --full`, and run an independent read-only review against `REVIEW.md` and `origin/main`.

## Expected byproducts and cleanup

- The dedicated worktree `/Users/ckh/repos/saltation-service-core-transfer-result-boundary` holds source, local commits, and approval artifacts. Retain it while local work continues.
- Compose project `saltation-it-service-core-transfer-result` and its private state and Oracle/MongoDB test volumes support replay. The harness stops its containers at exit. Retain the stopped resources and test volumes; leave other projects and volumes in place.
- Keep verification logs and task-local ignored overrides in `.evidence/`. Credentials stay in the harness-managed private state.

## Tests and proof

The `deposits` and `loans` integration suites verify term-deposit catalog, open, read, early close, maturity job, internal identity route, loan disbursement, read, partial/full repayment, linked-account locking, idempotency/conflict replay, and outbox events. Full `repo.py verify --full` rechecks all 29 registered gates.

## Risks and mitigations

Preserve `bank::features::deposits::MaturityJob` public export, exact idempotency request hashes, ascending account lock order, `C:<customer_id>` scope binding, single-transaction commits of ledger + request outcome + outbox, and replay `outcome::annotate` fields. Compare all SQL files and `contracts/openapi/public.yaml` against `origin/main` to confirm zero unintended changes.

## Rollback or recovery

Revert the Phase 4 local commit on `change/service-core-transfer-result-boundary` to restore the previous `deposits` and `loans` handlers. There are no schema migrations in the change.

## Open questions

None for Phase 4.
