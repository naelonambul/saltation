# Separate the financial core for transaction history

## Summary

Continue the first-party bootcamp banking split with the existing transaction-history route. The accounts HTTP handler owns request validation and the Open Banking response. Extend the existing private accounts core to own customer-scoped Oracle reads, filtering and sequence pagination. Keep this in the accounts feature. A separate top-level history component would expose an internal read dependency and duplicate the boundary already established for balance.

## Files and components that change

- `bank/src/features/accounts/mod.rs` keeps authentication and inquiry scope, validation order, KST date and time parsing, cursor parsing, JSON formatting, error mapping, and outcome annotation. Translate wire codes into core filter and ordering inputs and the numeric next cursor into the existing response fields.
- `bank/src/features/accounts/core.rs` adds the customer-scoped history read operation and returns a named page and named transaction records. Keep Oracle row decoding private. Use the existing three history SQL files, statement names and bind values. Keep both reads on the existing database lease and request stats. Preserve empty windows, sequence bounds, maximum page size of 25, one-row lookahead, and the next cursor derived from the last returned row.
- Keep the public and generator listener routes, OpenAPI contract, SQL files, account balances and existing balance behavior. The transfer result and execution paths belong to later changes.

## Order of work

1. Move the history statements, scoped reads and pagination to `core.rs`. Wire the handler in `mod.rs` to the returned page. Review the diff against the existing contract and run `CARGO_BUILD_JOBS=1 scripts/dev/ci-rust.sh clippy` with the job limit propagated into the container.
2. On the Mac mini use the dedicated `SALTATION_IT_PROJECT=saltation-it-service-core-history` project. Initialize a fresh test schema with `CARGO_BUILD_JOBS=1 scripts/dev/it-oracle.sh migrations` before running `CARGO_BUILD_JOBS=1 scripts/dev/it-oracle.sh accounts` in the same project. The migrations command prepares the test-only Oracle diagnostic view grants used by the existing account tuning tests.
3. On each clean verification commit, classify with `python3 scripts/oracle_pr_route.py --local-change service-core-history-boundary`. Run `CARGO_BUILD_JOBS=1 SALTATION_IT_PROJECT=saltation-it-service-core-history python3 scripts/repo.py verify --change service-core-history-boundary --full`. Keep Cargo processes serial across the host and its Colima VM, with one build job reaching the Cargo process even through container wrappers.

## Expected byproducts and cleanup

- The dedicated worktree `/Users/ckh/repos/saltation-service-core-history-boundary` holds source and approval artifacts. Retain it through review.
- Compose project `saltation-it-service-core-history` and its private state and Oracle/MongoDB test volumes support replay. The harness stops its containers at exit. Retain the stopped resources and test volumes. Use task-local ignored overrides for container job limits or subnet assignments if needed. Leave other projects and volumes in place.
- Keep verification logs and any task-local overrides in ignored `.evidence/`. Credentials stay in the harness-managed private state.

## Tests and proof

The existing accounts suite checks the public response contract, 25/5 pagination in descending order, ascending order, direction filtering, exact SQL time bounds and query plans, term-deposit and loan history, and rejection for other customers. The registered browser test exercises the real login, balance, history and transfer flow across browser time zones. Full verification also rechecks the previous balance slice.

## Risks and mitigations

Preserve the authenticated customer ID predicate on the account lookup before querying rows. Keep the current boundary clipping for both cursor directions, and keep the inclusive final second implemented as an exclusive bound. Preserve error ordering and request outcome attribution. Compare the SQL statement files and public contract to the baseline bytes during review.

## Rollback or recovery

Revert the change to restore the previous history handler. There are no schema migrations in the change.

## Open questions

None for the transaction-history slice.
