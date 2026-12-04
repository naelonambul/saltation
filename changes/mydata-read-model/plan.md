# Implementation Plan

## Summary

Replace ad-hoc `serde_json::json!` assembly in `bank/crates/service/src/features/mydata/` with strongly typed read-model projection structs (`Serialize`) and wrap the 6-collection `GET /mydata/v1/accounts` read in an Oracle `SET TRANSACTION READ ONLY` snapshot so concurrent product contributions never produce a torn cross-collection view.

All existing MyData OpenAPI wire shapes (`contracts/openapi/mydata.yaml`), fixed institution code `998` (`살테이션은행`), direct internal `1..=16`-digit account references, and integer-only KRW amounts (`i64`) remain unchanged.

## Files and components that change

- `bank/crates/service/src/features/mydata/read_model.rs`: New typed projection module defining `InstitutionView`, `ProductCatalogView`, `AccountsProjection`, `AccountView`, `InstallmentView`, `InsuranceView`, `SavingsView`, `InvestmentView`, `PensionView`, `TransactionsProjection`, and `TransactionView` (plus pure repository/mapping helpers and unit tests).
- `bank/crates/service/src/features/mydata/sql/set_read_only.sql`: Plain-SQL `SET TRANSACTION READ ONLY` statement for single-SCN snapshot isolation.
- `bank/crates/service/src/features/mydata/mod.rs`: Wire `read_model` repository functions into `institutions`, `accounts` (executing `SET TRANSACTION READ ONLY` before the 6 queries and ending the read-only transaction cleanly via rollback before returning the pooled session), and `transactions`.
- `bank/tests/mydata_tier2.rs`: Add an Oracle integration test proving concurrent demand-to-savings/pension contributions vs `GET /mydata/v1/accounts` never observe a torn balance sum (exact KRW conservation on every snapshot) and that subsequent writes on the same pool succeed cleanly without `ORA-01453`.

## Order of work

1. **Introduce typed MyData read-model structs and `SET TRANSACTION READ ONLY` snapshot isolation**
   - Files: `bank/crates/service/src/features/mydata/read_model.rs`, `bank/crates/service/src/features/mydata/sql/set_read_only.sql`, `bank/crates/service/src/features/mydata/mod.rs`.
   - Action: Extract typed projection structs and repository queries into `read_model.rs`, wrap `accounts` 6-collection reads in `SET TRANSACTION READ ONLY` with guaranteed transaction cleanup, preserve exact JSON field names and integer `i64` amounts, and keep zero new code comments + `#![forbid(unsafe_code)]`.
   - Proof: `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy && scripts/dev/ci-rust.sh test` passes.

2. **Add concurrent snapshot-consistency Oracle integration test**
   - Files: `bank/tests/mydata_tier2.rs`.
   - Action: Add an integration test driving repeated concurrent contributions alongside `GET /mydata/v1/accounts` (and verifying OpenAPI schema conformance + post-read writeability on the same DB pool).
   - Proof: `scripts/dev/it-oracle.sh mydata-tier2` passes (all existing + new concurrent snapshot test).

3. **Full verification and independent review**
   - Files: `changes/mydata-read-model/review.md` (after verification).
   - Action: Commit clean implementation, run independent read-only review (`gpt-6.2-astra --effort low`), commit `review.md`, and run `python3 scripts/repo.py status --change mydata-read-model`, `python3 scripts/oracle_pr_route.py --local-change mydata-read-model`, and `python3 scripts/repo.py verify --change mydata-read-model --full`.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`, `blocked`, or `not-run` checks and `repo.py status` clean.

## Expected byproducts and cleanup

- **Local Cargo target volume (`saltation-cargo-target-guarded-v1`)**: Existing shared cache volume; retain.
- **Verification evidence (`.evidence/<run>/evidence.json`)**: Git-ignored local proof; retain.

## Tests and proof

- `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy && scripts/dev/ci-rust.sh test`
- `scripts/dev/it-oracle.sh mydata-tier2`
- `python3 scripts/repo.py status --change mydata-read-model`
- `python3 scripts/oracle_pr_route.py --local-change mydata-read-model`
- `python3 scripts/repo.py verify --change mydata-read-model --full`

## Risks and mitigations

- **Risk: `SET TRANSACTION READ ONLY` leaves a pooled session in read-only mode or fails with `ORA-01453` if a prior statement started a transaction.**
  - *Mitigation*: Execute `SET TRANSACTION READ ONLY` as the very first statement inside `state.db.run_in` and explicitly call `s.rollback()` (or end the read-only transaction before returning the session), and test follow-up writes on a 1-connection pool in `mydata_tier2.rs`.
- **Risk: Field rename or null-omission drift against `contracts/openapi/mydata.yaml`.**
  - *Mitigation*: Existing `mydata_tier2` OpenAPI schema validation tests validate every endpoint response against `contracts/openapi/mydata.yaml`, plus unit tests in `read_model.rs`.
- **Risk: `comment-ratchet` or OTN Oracle DB disclosure violation.**
  - *Mitigation*: Zero new code comments in `.rs` files; never record Oracle DB query timings/wait stats in committed files or PR text (`REVIEW.md`).

## Rollback or recovery

- Revert the squash commit to restore inline `json!` construction in `mydata/mod.rs`. No schema migration or contract change is involved.

## Open questions

None.
