# Plan — MyData Tier 2 Services (`mydata-tier2-services`)

## Summary

Implement Astra's Tier 2 MyData product services on top of the merged Tier 1 architecture (`41f06c0`), preserving Saltation's two hard invariants:
1. **Fixed institution `998` (`살테이션은행`) and internal `1..=16`-digit `account.account_no` directly** (no external institution lookup or variable-width external account keys).
2. **Integer-only KRW and share quantities (`NUMBER(15,0)` / `i64`)** across Oracle DDL, Rust, JSON, and OpenAPI (zero interest rates, zero floats/decimals, zero fractional shares).

All cash movements between customer bank accounts and Tier 2 product domains settle exclusively through the Core product-movement contract (`shared::product_movement::execute` -> `POST /core/v1/movements` when `SALTATION_ROLE=service`, or in-process `core_rpc::movements::execute` when `SALTATION_ROLE=all`). Investment `BUY`/`SELL` trades settle strictly inside the investment sub-ledger without calling Core.

## Files and Components

- **Core Movement & Event Contracts (Unit 0 — Coordinator)**
  - `bank/src/core_rpc/movements.rs`: add `SavingsContribution`, `SavingsPayout`, `InvestmentDeposit`, `InvestmentWithdrawal`, `PensionContribution`, `PensionPayout` to `MovementReason`, update `MovementCommand::valid_payload()` pairing rules, and extend unit tests.
  - `contracts/schemas/event-payloads.schema.json`: add the 6 new reasons to `product.movement.properties.reason.enum` and add `"savings_missed"` to `rollover.job_completed.properties.job.enum`.
  - `scripts/ops/test_event_contracts.py`: update contract fixtures/assertions for the new `MovementReason` and rollover job values.
- **Installment Savings Schedule (Unit 1 — Astra Low Worker)**
  - `bank/migrations/0027_savings.sql`: `savings_plan`, `savings_schedule`, `savings_operation` tables.
  - `bank/src/features/savings/mod.rs` + `bank/src/features/savings/sql/*.sql`: `/savings/v1/plans`, `/savings/v1/plans/{plan_no}`, `/savings/v1/plans/{plan_no}/contribute`, `/savings/v1/plans/{plan_no}/close`, and `SavingsMissedJob` (`savings_missed` rollover job).
  - `contracts/openapi/savings.yaml`: OpenAPI 3.1 contract for `/savings/v1/*`.
- **Investment Sub-ledger (Unit 2 — Astra Low Worker)**
  - `bank/migrations/0028_investment.sql`: `investment_account`, `investment_holding`, `investment_trade`, `investment_operation` tables.
  - `bank/src/features/investment/mod.rs` + `bank/src/features/investment/sql/*.sql`: `/investment/v1/accounts`, `/investment/v1/accounts/{inv_account_no}`, `/deposit`, `/withdraw`, `/trades`.
  - `contracts/openapi/investment.yaml`: OpenAPI 3.1 contract for `/investment/v1/*`.
- **Auto/Guarantee Insurance & Insured Parties (Unit 3 — Astra Low Worker)**
  - `bank/migrations/0029_insurance_auto_insured.sql`: expand `insurance_policy.product_code` check constraint to `LIFE | HEALTH | PROPERTY | AUTO | GUARANTEE` and add `insurance_insured_party` table.
  - `bank/src/features/insurance/mod.rs` + new SQL under `bank/src/features/insurance/sql/`: accept optional `insured_parties` on policy enroll (requiring `>= 1` entry with `vehicle_no` when `product_code == "AUTO"`), persist and return `insured_parties` on policy detail without breaking Tier 1 callers.
  - `contracts/openapi/insurance.yaml`: update schema for `AUTO`/`GUARANTEE` and `insured_parties`.
- **Pension Accounts (Unit 4 — Astra Low Worker)**
  - `bank/migrations/0030_pension.sql`: `pension_account`, `pension_transaction`, `pension_operation` tables.
  - `bank/src/features/pension/mod.rs` + `bank/src/features/pension/sql/*.sql`: `/pension/v1/accounts`, `/pension/v1/accounts/{pension_no}`, `/contribute`, `/withdraw`.
  - `contracts/openapi/pension.yaml`: OpenAPI 3.1 contract for `/pension/v1/*`.
- **Integration, MyData Projection, Tests & Review (Unit 5 — Coordinator + Astra Low Reviewer)**
  - `bank/src/shared/db/migrations.rs` & `bank/tests/migrations.rs`: register migrations `0027`..`0030` and assert `1..=30`.
  - `bank/src/features/mod.rs`, `bank/src/app.rs`, `bank/src/main.rs`: mount `savings`, `investment`, `pension` routers in `public_routes()` (automatically inheriting F-27a maintenance gating) and register `SavingsMissedJob` in rollover registry.
  - `bank/src/features/mydata/mod.rs`, `bank/src/features/mydata/sql/*.sql`, `contracts/openapi/mydata.yaml`: extend `GET /mydata/v1/accounts` to project `SAVINGS`, `INVESTMENT`, and `PENSION` rows (`balance_amt` integer, `withdrawable_amt = 0`).
  - `bank/tests/mydata_tier2.rs`: live Oracle 19c end-to-end tests for all 4 Tier 2 services, rollover job `savings_missed`, `GET /mydata/v1/accounts` Tier 2 projection, idempotency replay/conflict, and isolated-subprocess split-Core HTTP `/core/v1/movements` test.
  - `spec.md`: apply approved `changes/mydata-tier2-services/spec.md` baseline copy.
  - `changes/mydata-tier2-services/review.md`: independent read-only review by Astra Low (`gpt-6.2-astra --effort low`).

## Order of Work

1. **Unit 0 (Coordinator — Core reasons & event schema)**
   - Files: `bank/src/core_rpc/movements.rs`, `contracts/schemas/event-payloads.schema.json`, `scripts/ops/test_event_contracts.py`.
   - Proof: `cargo test --manifest-path bank/Cargo.toml --lib movements` and `python3 -m unittest scripts/ops/test_event_contracts.py`.
2. **Parallel Fan-Out (Units 1, 2, 3, 4 — 4 Astra Low workers, disjoint files)**
   - **Unit 1 (`savings`)**: `bank/migrations/0027_savings.sql`, `bank/src/features/savings/**`, `contracts/openapi/savings.yaml`.
   - **Unit 2 (`investment`)**: `bank/migrations/0028_investment.sql`, `bank/src/features/investment/**`, `contracts/openapi/investment.yaml`.
   - **Unit 3 (`insurance` extension)**: `bank/migrations/0029_insurance_auto_insured.sql`, `bank/src/features/insurance/**`, `contracts/openapi/insurance.yaml`.
   - **Unit 4 (`pension`)**: `bank/migrations/0030_pension.sql`, `bank/src/features/pension/**`, `contracts/openapi/pension.yaml`.
   - Proof (per unit after wiring or via targeted checks): zero comments (`comment-ratchet`), no `unsafe`, OpenAPI YAML valid, deterministic SHA-256 operation-scoped Core idempotency keys, exact integer arithmetic.
3. **Unit 5 (Coordinator — Wiring, MyData projection, Oracle + Split-Core tests, Baseline apply)**
   - Files: `bank/src/shared/db/migrations.rs`, `bank/tests/migrations.rs`, `bank/src/features/mod.rs`, `bank/src/app.rs`, `bank/src/main.rs`, `bank/src/features/mydata/**`, `contracts/openapi/mydata.yaml`, `bank/tests/mydata_tier2.rs`, `spec.md`.
   - Proof: `CARGO_BUILD_JOBS=1 python3 scripts/repo.py verify --change mydata-tier2-services --full` (29/29 checks passing, zero `failed`/`blocked`/`not-run`).
4. **Independent Review (Astra Low)**
   - Read-only review of the full diff against `spec.md`, `REVIEW.md`, idempotency/concurrency edge cases, Oracle NULL uniqueness, and integer overflow/division safety; record verdict in `changes/mydata-tier2-services/review.md`.

## Key Risks and Mitigations

- **Oracle `UNIQUE` constraint NULL semantics & constraint naming on `ALTER TABLE`**:
  - In `0029_insurance_auto_insured.sql`, `insurance_policy.product_code` has an inline unnamed `CHECK` constraint from `0026_insurance.sql`. Dropping it safely requires a PL/SQL block querying `USER_CONSTRAINTS` / `USER_CONS_COLUMNS` for the `CHECK` constraint on `INSURANCE_POLICY.PRODUCT_CODE` before adding the expanded named constraint `insurance_policy_product_ck`.
  - Never create `UNIQUE (parent_id, nullable_idem_key)` where multiple unpaid rows have `NULL` `idem_key`; store operation-scoped SHA-256 keys on paid rows and enforce at most one `DUE`/`SCHEDULED` conflict-free state.
- **Core movement idempotency collisions**:
  - Core scopes idempotency by `P:{product_domain}:{caller_id}`. Every Tier 2 feature MUST derive its Core `idempotency_key` as the 64-char SHA-256 hex digest of `(domain, op, customer_id, entity_ref, client_idem_key)` and use deterministic entity numbers (`SAV...`, `INV...`, `TRD...`, `PEN...`) so retries after partial failure replay cleanly.
- **Integer overflow in `investment` trades**:
  - Use `checked_mul` and `checked_add` (`i64`) for `quantity * unit_price <= 999_999_999_999` and cumulative `cost_basis` / `market_value` so large inputs return HTTP `400` instead of panicking or overflowing.
- **Rollback**:
  - All changes are isolated on branch `change/mydata-tier2-services` in worktree `/Users/ckh/repos/saltation-mydata-tier2-services` until merged; rollback before merge is deleting the branch/worktree.

## Expected Byproducts and Cleanup

- **Worktree & branch**: `/Users/ckh/repos/saltation-mydata-tier2-services` (`change/mydata-tier2-services`), owned by this change; retained until PR merge and owner cleanup confirmation.
- **Verification evidence**: `.evidence/<timestamp>/evidence.json` inside the worktree (gitignored), retained for PR verification reporting.
- **Scratch worker briefs**: `<appDataDir>/brain/2a815a8b-f389-47f4-85eb-5a4b30f5e831/scratch/*.md`, disposable after completion.
- **Oracle IT containers (`saltation-it`)**: shared local test database volume `saltation-it_oradata`; never deleted by this change (tables are created cleanly by migrations `0027`..`0030` during `it-oracle.sh`).
