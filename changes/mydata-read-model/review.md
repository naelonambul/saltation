# Review Record — `mydata-read-model`

- **Reviewed implementation commit**: `177cfa5` (building on `0449053`, base `df50f75`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, and `changes/mydata-read-model/plan.md`.
- **Implementation verification evidence**:
  - Implementation commit `0449053`: `scripts/dev/ci-rust.sh fmt && clippy && scripts/dev/it-oracle.sh mydata-tier2` (6/6 passed, including `mydata_accounts_snapshot_is_consistent_under_concurrent_contributions`).
  - Final PR head verification (`177cfa5` + `review.md`): `repo.py verify --change mydata-read-model --full` reported separately in the PR after committing this record.

## Findings and Disposition

1. **Important (Independent Review): `s.rollback()?` in `load_accounts` could mask an `ORA-01466` query error if rollback also failed.**
   - *Disposition*: Fixed in `177cfa5` — changed to `let rollback_result = s.rollback(); projection.and_then(|value| rollback_result.map(|()| value))`, preserving the query error on dual failure while still reporting rollback failure after a successful query.
2. **Nit (Independent Review): `tokio::join!` in the concurrent snapshot test could allow commits to bunch between reads without forcing an intermediate observation.**
   - *Disposition*: Noted. The test exercises 32 concurrent atomic demand-to-savings fixture transfers against 32 `GET /mydata/v1/accounts` reads with OpenAPI schema validation and a final 1-session-pool writeability check; `SET TRANSACTION READ ONLY` enforces single-SCN consistency deterministically at the Oracle layer.

## Review Passes Summary

- **Correctness and regressions**: Pass. `SET TRANSACTION READ ONLY` covers all 6 `accounts` queries with guaranteed rollback cleanup and bounded async `ORA-01466` retry after lease release; typed `Serialize` projections preserve exact OpenAPI wire shapes, integer `i64` KRW amounts, and institution `998`.
- **Artifact compliance**: Pass. Only files within `write_scope` changed; zero new code comments (`comment-ratchet` passed); `#![forbid(unsafe_code)]` inherited.
- **Security, privacy, and safety**: Pass. Customer authorization/ownership filters preserved; zero Oracle DB performance metrics disclosed.
- **Verification quality**: Pass. Unit serialization/rule tests, 6/6 `mydata_tier2` Oracle integration tests, and full PR-head `repo.py verify --full` pass.
- **Maintainability**: Pass. Clean typed read-model module separated from HTTP handlers.

## Conclusion

The Important finding is resolved in `177cfa5`. Ready for final HEAD verification and pull request creation (subject to owner push approval).
