# Separate the service and financial core for bank balance inquiries

## Summary

Give the bootcamp's first-party banking app a service boundary inside the existing Rust Bank. Start with the existing balance inquiry. The channel owns the public HTTP contract. The financial core owns the customer-scoped Oracle read and the available balance rule. Keep the two responsibilities in the accounts feature as private modules. Reject a top-level service and core split for this slice because it would move unrelated features and introduce a shared interface beyond the one operation in scope.

## Files and components that change

- `bank/src/features/accounts/mod.rs` keeps the public route, caller authentication and inquiry scope gate, Open Banking parameter validation, response mapping, and outcome annotation.
- `bank/src/features/accounts/core.rs` owns the balance query and the available balance calculation. Expose one feature-private function that takes the verified customer ID, account handle, database handle, and request stats. Return named balance data and the existing database error so the HTTP handler can keep its current error and outcome mapping.
- Reuse `bank/src/features/accounts/sql/select_balance.sql` from the core module. Keep its customer ID predicate and query telemetry name. Keep the public OpenAPI contract, Oracle schema, listeners, authentication flow, and outbox behavior. Multiple institutions and v1 compatibility are outside this change.

## Order of work

1. Add the private balance core in `core.rs` and wire `mod.rs` to call it. Keep the HTTP handler's validation order and status and response-code mapping. Run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy`.
2. Use the existing Oracle integration suite on the Mac mini via `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-balance scripts/dev/it-oracle.sh accounts`. Confirm the current response contract, rejection of a different customer's request, malformed parameters, and deposit and loan balance responses. Keep request stats and the account outcome annotation at their current call sites or their equivalent boundary.
3. On each clean verification commit, classify with `python3 scripts/oracle_pr_route.py --local-change service-core-balance-boundary` and run `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-balance python3 scripts/repo.py verify --change service-core-balance-boundary --full`. Run Cargo processes serially across the Mac mini and its Colima VM.

## Expected byproducts and cleanup

- The isolated worktree `/Users/ckh/repos/saltation-service-core-balance-boundary` holds the approved packet and source work. Keep it through review.
- The dedicated Compose project `saltation-it-service-core-balance` uses test-only Oracle and MongoDB volumes and a private state directory under the integration harness cache. Let the harness stop its containers and retain stopped resources and volumes for verification replay. Leave other projects and volumes in place.
- Retain evidence under `.evidence/` and leave it out of the commit. Keep credentials in the existing harness-managed private state.

## Tests and proof

The focused accounts suite drives the Bank routers against Oracle with synthetic accounts. The standard harness also starts MongoDB for its event infrastructure. The balance path requires Rust Bank and Oracle. Full verification covers the repository's existing runtime and contract checks, including behavior shared with other features.

## Risks and mitigations

Keep the same customer scope in the SQL and consume only the authenticated customer ID from the handler. Verify the non-disclosing not-found response for other customers. Preserve the same Oracle statement and stats collection so the split adds no round trip. Preserve business time, required response fields, error ordering, and the outcome annotation.

## Rollback or recovery

Revert the PR to restore the original balance handler. The change has no schema or deployable migration.

## Open questions

None for the first-party balance slice.
