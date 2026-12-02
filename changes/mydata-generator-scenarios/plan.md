# Plan — Rust `generator-mydata` Tier 1 & Tier 2 Scenarios (`mydata-generator-scenarios`)

## Summary

Add `saltation-gen generator-mydata --run-id <id> [--normal-count <n>] [--fraud-cycles <n>]` to the unified Rust generator (`generator/src/`) to generate realistic normal and FDS fraud traffic (`normal`, `M1`..`M4`) across all Tier 1 and Tier 2 MyData product services (`/mydata/v1/*`, `/installment/v1/*`, `/insurance/v1/*`, `/savings/v1/*`, `/investment/v1/*`, `/pension/v1/*`) with F-34 pre-request ground-truth labels in MongoDB `truth.labels`.

## Files and Components

- **Shared Truth & Bank HTTP Boundary (`generator/src/shared/`)**
  - `generator/src/shared/truth/store.rs`: allow `"M1" | "M2" | "M3" | "M4"` in `Label::new`.
  - `generator/src/shared/bank/mydata.rs` & `generator/src/shared/bank.rs`: add typed async HTTP helpers for all Tier 1 & Tier 2 endpoints (`mydata_institutions`, `mydata_accounts`, `mydata_transactions`, `installment_open`, `installment_repay`, `insurance_enroll`, `insurance_pay_premium`, `insurance_claim`, `savings_open`, `savings_contribute`, `savings_close`, `investment_open`, `investment_deposit`, `investment_trade`, `investment_withdraw`, `pension_open`, `pension_contribute`, `pension_withdraw`) using integer-only KRW (`i64`) and customer Bearer tokens.
- **Feature Driver & CLI (`generator/src/features/mydata.rs`, `generator/src/features/mod.rs`, `generator/src/app/{cli,run}.rs`)**
  - `generator/src/features/mydata.rs`: implement `run(bank, truth, run_id, normal_count, fraud_cycles)` loading `truth.roster`, logging in selected actors with `inquiry transfer` scope, writing F-34 `Label` documents to `truth.labels` BEFORE every HTTP call, running `normal_count` full Tier 1/Tier 2 lifecycles and `fraud_cycles` cycles of `M1`, `M2` (2 distinct customers sharing `vehicle_no`), `M3`, and `M4`, recording `start_run` / `finish_run`, and returning JSON summary `{ run_id, normal_customers, fraud_instances: { M1, M2, M3, M4 }, requests_sent, labels_written }`.
  - `generator/src/app/cli.rs` & `generator/src/app/run.rs`: register `GeneratorMydata` subcommand (`generator-mydata --run-id <id> [--normal-count 2] [--fraud-cycles 1]`).
- **Tests & Baseline (`generator/tests/mydata_driver.rs`, `spec.md`)**
  - `generator/tests/mydata_driver.rs`: unit & wire-level tests (using a local axum mock Bank server + CLI parsing + `M1`..`M4` label tests) verifying CLI contract, integer-only payloads, pre-request label ordering, and exact `normal` + `M1`..`M4` execution.
  - `spec.md`: apply approved `changes/mydata-generator-scenarios/spec.md` baseline copy.

## Order of Work

1. **Unit 1 (Astra Low Worker — Rust `generator-mydata` implementation & tests)**
   - Files: `generator/src/shared/truth/store.rs`, `generator/src/shared/bank.rs`, `generator/src/shared/bank/mydata.rs`, `generator/src/features/mod.rs`, `generator/src/features/mydata.rs`, `generator/src/app/cli.rs`, `generator/src/app/run.rs`, `generator/tests/mydata_driver.rs`.
   - Proof: `CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh lint && CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh test`.
2. **Unit 2 (Coordinator — Baseline apply, Astra Low independent review & full verification)**
   - Apply `spec.md`, commit cleanly, run Astra Low read-only review (`changes/mydata-generator-scenarios/review.md`), and run `CARGO_BUILD_JOBS=1 python3 scripts/repo.py verify --change mydata-generator-scenarios --full` (27/27 checks passing).

## Key Risks and Mitigations

- **Architecture boundary test (`generator/tests/boundaries/architecture.rs`)**: `features::mydata` must import only from `crate::shared::*` (never sibling features) and keep helpers private; `ci-generator.sh test` verifies this automatically.
- **OpenAPI conformance (`generator/tests/boundaries/bank.rs`)**: Keep existing `OPERATIONS` intact and match exact Tier 1/Tier 2 OpenAPI paths and integer payloads.
- **Zero comments & `-F unsafe-code`**: Zero code comments (`comment-ratchet`) and zero `unsafe`.
- **Rollback**: Isolated on `change/mydata-generator-scenarios` until merged.

## Expected Byproducts and Cleanup

- **Worktree & branch**: `/Users/ckh/repos/saltation-mydata-generator-scenarios` (`change/mydata-generator-scenarios`), retained until PR merge and owner cleanup confirmation.
- **Verification evidence**: `.evidence/<timestamp>/evidence.json` inside the worktree (gitignored).
- **Scratch briefs**: `<appDataDir>/brain/2a815a8b-f389-47f4-85eb-5a4b30f5e831/scratch/*.md`.
