# Separate the financial core for transfer result inquiries

## Summary

Continue the first-party bootcamp banking split along the Astra-recommended sequence with the existing transfer-result route (`POST /v2.0/transfer/result`). The transfers HTTP handler owns request validation, Open Banking response formatting, and missing-item fallback encoding. Introduce a private `transfers/core.rs` module that owns customer-scoped Oracle reads against `transaction_request` by `(idem_scope, idem_key, request_type = 'TRANSFER')`, preparing the same private core boundary for the subsequent transfer-execution and slim-core money-movement slices. Rejected alternative: placing transfer-result reads in a top-level shared query crate now would expose internal SQL/storage details prematurely before transfer execution is separated.

## Files and components that change

- `bank/src/features/transfers/mod.rs` keeps authentication (`AuthCustomer`), `req_list` length validation (`1..=25`), Open Banking JSON response assembly (`res_cnt`, `res_list`, `tran_no` injection, and `404` fallback item formatting), and error mapping. Remove direct `SELECT_RESULT` execution from `result` and call `core::read_results`.
- `bank/src/features/transfers/core.rs` adds the customer-scoped transfer-result read operation (`read_results`) returning named lookup records (`TransferResultRecord` with `org_bank_tran_id` and `Option<StoredTransferResult>` containing `status`, `rsp_code`, and `response_json`). Keep `SELECT_RESULT` (`transfers.select_result`, `sql/select_result.sql`), `C:<customer_id>` scope formatting, and Oracle row decoding private to `core.rs`. Keep all lookups on one database lease (`db.run_in(stats, ...)`) and preserve request stats.
- `bank/tests/transfers.rs` extends the transfer-result assertions to verify cross-customer isolation (customer B querying customer A's `org_bank_tran_id` receives the `404` item) and unknown `org_bank_tran_id` handling alongside the existing successful result contract check.
- Keep the public and generator listener routes, OpenAPI contract, SQL files, and transfer execution (`withdraw`) behavior unchanged. Transfer execution and slim-core money-movement delegation belong to later changes.

## Order of work

1. Delegate implementation to `gpt-6.2-sol` (with a closed brief within `write_scope`): create `bank/src/features/transfers/core.rs`, wire `result` in `bank/src/features/transfers/mod.rs` to `core::read_results`, and add cross-customer and unknown-ID transfer-result assertions in `bank/tests/transfers.rs`. Re-inspect the diff and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy` with the job limit propagated into the container.
2. On the Mac mini use the dedicated `SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result` project. Initialize a fresh test schema with `CARGO_BUILD_JOBS=1 scripts/dev/it-oracle.sh migrations` before running `CARGO_BUILD_JOBS=1 scripts/dev/it-oracle.sh transfers` in the same project.
3. On each clean verification commit, classify with `python3 scripts/oracle_pr_route.py --local-change service-core-transfer-result-boundary`. Run `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-transfer-result python3 scripts/repo.py verify --change service-core-transfer-result-boundary --full`. Keep Cargo processes serial across the host and its Colima VM, with one build job reaching the Cargo process even through container wrappers.
4. Run an independent read-only review against `REVIEW.md` and `origin/main` before opening the pull request.

## Expected byproducts and cleanup

- The dedicated worktree `/Users/ckh/repos/saltation-service-core-transfer-result-boundary` holds source and approval artifacts. Retain it through review.
- Compose project `saltation-it-service-core-transfer-result` and its private state and Oracle/MongoDB test volumes support replay. The harness stops its containers at exit. Retain the stopped resources and test volumes through review; leave other projects and volumes in place.
- Keep verification logs and any task-local ignored overrides in `.evidence/`. Credentials stay in the harness-managed private state.

## Tests and proof

The `transfers` integration suite verifies the `TransferResultResponse` OpenAPI contract, successful result retrieval for the authenticated customer's `org_bank_tran_id`, `404` item responses for another customer's `org_bank_tran_id` and unknown IDs, plus existing transfer idempotency and balance invariants. `outcomes` verifies outcome coverage on `/v2.0/transfer/result`. Full `repo.py verify --full` rechecks all registered Rust, Python, Web, Oracle, and control-plane gates.

## Risks and mitigations

Preserve the authenticated customer scope predicate (`C:<customer_id>`) inside `core.rs` so one customer can never read another customer's transfer result. Preserve item ordering, `tran_no` injection into stored response bodies, invalid `req_list` (`0` or `>25`) error responses, `404` fallback payload fields, and single-lease request telemetry. Compare `select_result.sql` and `contracts/openapi/public.yaml` against `origin/main` to confirm zero unintended changes.

## Rollback or recovery

Revert the change to restore the inline `SELECT_RESULT` query in `bank/src/features/transfers/mod.rs`. There are no schema migrations in the change.

## Open questions

None for the transfer-result slice.
