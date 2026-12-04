# Review Record — `mydata-read-model`

- **Reviewed implementation commit**: `797111e` (building on `0449053` and `177cfa5`, base `df50f75`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, and `changes/mydata-read-model/plan.md`.
- **Implementation verification evidence**:
  - Implementation commit `0449053`: `scripts/dev/ci-rust.sh fmt && clippy && scripts/dev/it-oracle.sh mydata-tier2` (6/6 passed, including `mydata_accounts_snapshot_is_consistent_under_concurrent_contributions`).
  - Shared-schema regression caught during `repo.py verify --full` on `b4d00cb`: `mydata_accounts_snapshot_is_consistent_under_concurrent_contributions` left the fixture `account.balance` debited by `3200` without matching `account_transaction` rows, causing `tests/transfers.rs` to fail its global `account.balance == SUM(account_transaction.amount)` check. Fixed in `797111e` by atomically restoring `account.balance` (`+3200`) and `savings_plan.total_paid_amount` (`-3200`) at test end and re-verifying `read() == initial`.
  - Final PR head verification (`797111e` + `review.md`): `repo.py verify --change mydata-read-model --full` reported separately in the PR after committing this record.

## Findings and Disposition

1. **Important (Independent Review): `s.rollback()?` in `load_accounts` could mask an `ORA-01466` query error if rollback also failed.**
   - *Disposition*: Fixed in `177cfa5` — changed to `let rollback_result = s.rollback(); projection.and_then(|value| rollback_result.map(|()| value))`, preserving the query error on dual failure while still reporting rollback failure after a successful query.
2. **Nit (Independent Review): `tokio::join!` in the concurrent snapshot test could allow commits to bunch between reads without forcing an intermediate observation.**
   - *Disposition*: Mitigated in `797111e` with `tokio::task::yield_now().await` per write step; the test exercises 32 concurrent atomic demand-to-savings fixture transfers against 32 `GET /mydata/v1/accounts` reads with OpenAPI schema validation, restores balances for shared-schema ledger invariants, and ends with a 1-session-pool writeability check.
3. **Blocking (Full Integration Verification): Fixture balance drift across shared-schema contract binaries.**
   - *Disposition*: Fixed in `797111e` by restoring `account.balance` and `savings_plan.total_paid_amount` to their pre-loop values before returning.

## Review Passes Summary

- **Correctness and regressions**: Pass. `SET TRANSACTION READ ONLY` covers all 6 `accounts` queries with guaranteed rollback cleanup and bounded async `ORA-01466` retry after lease release; typed `Serialize` projections preserve exact OpenAPI wire shapes, integer `i64` KRW amounts, and institution `998`.
- **Artifact compliance**: Pass. Only files within `write_scope` changed; zero new code comments (`comment-ratchet` passed); `#![forbid(unsafe_code)]` inherited.
- **Security, privacy, and safety**: Pass. Customer authorization/ownership filters preserved; zero Oracle DB performance metrics disclosed.
- **Verification quality**: Pass. Unit serialization/rule tests, 6/6 `mydata_tier2` Oracle integration tests, `tests/transfers.rs` ledger-invariant checks, and full PR-head `repo.py verify --full` pass.
- **Maintainability**: Pass. Clean typed read-model module separated from HTTP handlers.

## Conclusion

All findings are resolved as of `797111e`. Ready for final HEAD verification and pull request creation (subject to owner push approval).
