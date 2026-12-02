# Plan: mydata-tier1-services

## Goal

Deliver the Tier 1 MyData-aligned services on top of the merged single-port `:8080` Service + `:8082` Core (`/core/v1/movements`) architecture:
1. **Tier 1-1 (`mydata`)**: Read-only MyData projection across Saltation's existing accounts, channels, installment contracts, and insurance policies.
2. **Tier 1-2 (`installment`)**: Principal-only installment finance service with exact-integer schedules, overdue rollover job, and Core product-movement settlement (`LOAN_DISBURSEMENT` / `LOAN_REPAYMENT`).
3. **Tier 1-3 (`insurance`)**: Synthetic insurance policy, premium billing, and claim payout service with separated `claim_decided_at` / `bank_settled_at` timestamps and Core product-movement settlement (`INSURANCE_PREMIUM` / `INSURANCE_CLAIM_PAYOUT`).

## Fixed Design Invariants (Owner Decisions)

- **Fixed institution, zero external-account uncertainty**: All Tier 1 services use Saltation's fixed institution code `998` (`살테이션은행`, seeded in `institution`) and Saltation's 16-character `account.account_no` directly. No external institution lookup or variable-width external account composite keys are introduced.
- **Integer-only money, zero decimals**: Every monetary field in Oracle DDL (`NUMBER(15,0)`), Rust structs (`i64`), JSON payloads, and OpenAPI schemas is a whole Korean won integer. No interest rates, fractional ratios, `DECIMAL`/`NUMBER(p,s)` (`s > 0`), or floating-point fields exist anywhere.
- **No direct ledger mutation**: `installment` and `insurance` never mutate `account`, `transfer`, or `account_transaction` directly; every money movement goes through `shared::product_movement` → Core `/core/v1/movements` (or `core_rpc::movements::execute` in `SALTATION_ROLE=all`).
- **Zero new code comments**: Maintain `comment-ratchet` compliance with zero comments added to source files.

## Execution Route

- **Route**: Coordinator + 3 parallel workers (`gpt-6.2-astra --effort low`) on disjoint `FILES`, followed by Coordinator wiring/verification and 1 independent read-only reviewer (`gpt-6.2-astra --effort low`).
- **Triggers for independent review**: persisted data (new migrations `0025_installment.sql`, `0026_insurance.sql`), public interfaces (`/mydata/v1/*`, `/installment/v1/*`, `/insurance/v1/*`), and money-moving product-service orchestration.

## Files and Components

| Unit | Owner | Disjoint Files | Responsibility |
|---|---|---|---|
| Unit 0 | Coordinator | `bank/src/shared/mod.rs`, `bank/src/shared/product_movement.rs`, `bank/src/app.rs` (`AppState` field), `bank/src/main.rs`, `contracts/schemas/event-payloads.schema.json`, `scripts/ops/test_event_contracts.py`, `infra/compose/compose.yml`, `infra/compose/.env.example`, `infra/lab/secrets.yml.example`, `infra/lab/ansible/wire-and-smoke.yml` | Shared product-movement dispatch helper (`service` RPC vs `all` in-process), `SALTATION_CORE_PRODUCT_SIGNING_KEY` wiring, and outbox event payload schemas |
| Unit 1 (Parallel) | Worker (`gpt-6.2-astra --effort low`) | `bank/src/features/mydata/**`, `contracts/openapi/mydata.yaml` | Read-only `/mydata/v1/institutions`, `/mydata/v1/accounts`, `/mydata/v1/accounts/{account_no}/transactions` |
| Unit 2 (Parallel) | Worker (`gpt-6.2-astra --effort low`) | `bank/migrations/0025_installment.sql`, `bank/src/features/installment/**`, `contracts/openapi/installment.yaml` | Installment contract/schedule DDL, `/installment/v1/contracts`, `/installment/v1/contracts/{contract_no}`, `/installment/v1/contracts/{contract_no}/repay`, `installment_overdue` rollover job |
| Unit 3 (Parallel) | Worker (`gpt-6.2-astra --effort low`) | `bank/migrations/0026_insurance.sql`, `bank/src/features/insurance/**`, `contracts/openapi/insurance.yaml` | Insurance policy/bill/claim DDL, `/insurance/v1/policies`, `/insurance/v1/policies/{policy_no}`, `/insurance/v1/policies/{policy_no}/premiums/pay`, `/insurance/v1/policies/{policy_no}/claims` |
| Unit 4 | Coordinator | `bank/src/features/mod.rs`, `bank/src/app.rs` (router + rollover wiring), `bank/tests/mydata_tier1.rs`, `spec.md` | Wire all 3 feature routers + rollover job, add Oracle + split-Core integration tests, promote `spec.md`, run full verification |

## Order of Work

1. **Unit 0 — Shared product-movement helper, signing key wiring, and event schemas**
   - Files: `bank/src/shared/mod.rs`, `bank/src/shared/product_movement.rs`, `bank/src/app.rs`, `bank/src/main.rs`, `contracts/schemas/event-payloads.schema.json`, `scripts/ops/test_event_contracts.py`, `infra/compose/compose.yml`, `infra/compose/.env.example`, `infra/lab/secrets.yml.example`, `infra/lab/ansible/wire-and-smoke.yml`.
   - `shared::product_movement::execute(state, stats, command)` dispatches to `core_client.post_movement(...)` with `core_rpc::product_token(signing_key, &command.product_domain, &command.caller_id)` when `state.core_client` is `Some` (failing closed if `core_product_signing_key` is unset), and to `core_rpc::movements::execute(&state.db, stats, command)` when `state.core_client` is `None`.
   - Add event payload schemas in `contracts/schemas/event-payloads.schema.json` for `installment.contract_created`, `installment.repaid`, `installment.overdue`, `insurance.policy_created`, `insurance.premium_paid`, `insurance.claim_decided`, and `product.movement` (if not already present).
   - Proof: `cargo check --manifest-path bank/Cargo.toml && python3 -m unittest scripts/ops/test_event_contracts.py -v`.

2. **Unit 1 (Parallel) — Tier 1-1 Common MyData Read Projection (`mydata`)**
   - Files: `bank/src/features/mydata/**`, `contracts/openapi/mydata.yaml`.
   - Implement customer-authenticated (`inquiry` scope) read-only endpoints:
     - `GET /mydata/v1/institutions`: fixed institution `998` (`살테이션은행`) + active product catalog (`DEMAND`, `TERM`, `LOAN`, `INSTALLMENT`, `INSURANCE`).
     - `GET /mydata/v1/accounts`: integrated customer assets across `account`, `installment_contract`, and `insurance_policy` with fixed `institution_code = "998"`, integer `balance_amt`, and integer `withdrawable_amt` (`balance` for active/dormant `DEMAND`, `0` otherwise).
     - `GET /mydata/v1/accounts/{account_no}/transactions`: customer-owned account transactions across all channels (`MOBILE`, `INBOUND`, `ATM`, `CARD`, `PRODUCT`, `SYSTEM`) from `account_transaction` joined with `transfer`, paginated by `before_seq` / `limit` (`1..=100`, default `50`) and optional `from_date`/`to_date`.
   - Zero ledger writes; returns `404` (`A0003`) if `account_no` does not belong to the authenticated customer.
   - Proof: `cargo test --manifest-path bank/Cargo.toml --lib mydata`.

3. **Unit 2 (Parallel) — Tier 1-2 Principal-Only Installment Finance (`installment`)**
   - Files: `bank/migrations/0025_installment.sql`, `bank/src/features/installment/**`, `contracts/openapi/installment.yaml`.
   - DDL (`0025_installment.sql`): `installment_contract` and `installment_schedule` tables with `NUMBER(15,0)` integer money columns, fixed `institution_code VARCHAR2(3) DEFAULT '998'`, `linked_account_id` FK to `account`, idempotency tracking (`idem_key` unique per customer/operation), business time (`occurred_at` / `due_date`) without DB defaults, and `recorded_at`.
   - Endpoints:
     - `POST /installment/v1/contracts`: validates `principal` (`1..=50_000_000`), `installment_count` (`2..=60`), `principal >= installment_count`, customer-owned active/dormant `DEMAND` account; generates exact-integer schedule (`base = principal / count`, `remainder = principal % count`, last installment = `base + remainder`); settles disbursement via `shared::product_movement` (`Credit`, `LoanDisbursement`, `product_domain = "installment"`, `caller_id = "installment-service"`).
     - `GET /installment/v1/contracts` & `GET /installment/v1/contracts/{contract_no}`: customer-owned contracts and schedules.
     - `POST /installment/v1/contracts/{contract_no}/repay`: validates integer `amount` (`1..=remaining_principal`), settles debit via `shared::product_movement` (`Debit`, `LoanRepayment`), allocates payment across `OVERDUE` then `SCHEDULED` rows in ascending `installment_no` order, closes contract when `remaining_principal == 0`.
   - Rollover job `installment_overdue`: marks `SCHEDULED` schedules with `due_date < business_date` as `OVERDUE` and emits `installment.overdue`.
   - Proof: `cargo test --manifest-path bank/Cargo.toml --lib installment`.

4. **Unit 3 (Parallel) — Tier 1-3 Synthetic Insurance (`insurance`)**
   - Files: `bank/migrations/0026_insurance.sql`, `bank/src/features/insurance/**`, `contracts/openapi/insurance.yaml`.
   - DDL (`0026_insurance.sql`): `insurance_policy`, `insurance_premium_bill`, and `insurance_claim` tables with `NUMBER(15,0)` integer money columns, fixed `institution_code VARCHAR2(3) DEFAULT '998'`, `linked_account_id` FK to `account`, separated `claim_decided_at` and `bank_settled_at` columns, and idempotency keys.
   - Endpoints:
     - `POST /insurance/v1/policies`: validates `product_code` (`LIFE | HEALTH | PROPERTY`), integer `monthly_premium` (`10_000..=5_000_000`), integer `coverage_limit` (`1_000_000..=500_000_000`), `term_months` (`12..=120`), customer-owned active/dormant `DEMAND` account; collects first premium via `shared::product_movement` (`Debit`, `InsurancePremium`, `product_domain = "insurance"`, `caller_id = "insurance-service"`).
     - `GET /insurance/v1/policies` & `GET /insurance/v1/policies/{policy_no}`: customer-owned policy, bills, and claims.
     - `POST /insurance/v1/policies/{policy_no}/premiums/pay`: pays next due/specified premium bill via `shared::product_movement` (`Debit`, `InsurancePremium`).
     - `POST /insurance/v1/policies/{policy_no}/claims`: validates integer `claim_amount` (`1..=coverage_limit`), decides deterministically (`APPROVED` when policy `ACTIVE` and `total_paid_claims + claim_amount <= coverage_limit`, else `REJECTED`), records `claim_decided_at`, settles approved payout via `shared::product_movement` (`Credit`, `InsuranceClaimPayout`), and stores `bank_settled_at` from the Core movement's `occurred_at`.
   - Proof: `cargo test --manifest-path bank/Cargo.toml --lib insurance`.

5. **Unit 4 — Wiring, Oracle + Split-Core Integration Proof, Review, and Full Verification**
   - Files: `bank/src/features/mod.rs`, `bank/src/app.rs`, `bank/tests/mydata_tier1.rs`, root `spec.md`.
   - Wire `mydata::router()`, `installment::router()`, `insurance::router()`, and `installment::overdue_rollover_job` in `app.rs`.
   - Add `bank/tests/mydata_tier1.rs` proving:
     - Fixed institution `998` and zero decimal values across all responses;
     - End-to-end installment open → Core `LOAN_DISBURSEMENT` → overdue rollover → repay → close;
     - End-to-end insurance enroll → Core `INSURANCE_PREMIUM` → premium pay → claim approve/reject → Core `INSURANCE_CLAIM_PAYOUT` with distinct `claim_decided_at` / `bank_settled_at`;
     - MyData `/mydata/v1/institutions`, `/mydata/v1/accounts` (showing `DEMAND`, `INSTALLMENT`, `INSURANCE` with exact integer `balance_amt`/`withdrawable_amt`), and `/mydata/v1/accounts/{account_no}/transactions` (no double counting);
     - Idempotent retry + conflict detection and F-27a maintenance `503 A0013` rejection;
     - Split `SALTATION_ROLE=service` + `SALTATION_ROLE=core` HTTP movement flow with `SALTATION_CORE_PRODUCT_SIGNING_KEY`.
   - Promote `changes/mydata-tier1-services/spec.md` to root `spec.md`, commit, run `python3 scripts/oracle_pr_route.py --local-change mydata-tier1-services` and `python3 scripts/repo.py verify --change mydata-tier1-services --full`, obtain independent read-only Astra Low review (`changes/mydata-tier1-services/review.md`), and re-verify HEAD.

## Risks and Mitigations

- **Riskiest step — Product-service state vs Core movement atomicity**: If Core commits a money movement (`LOAN_DISBURSEMENT`, `LOAN_REPAYMENT`, `INSURANCE_PREMIUM`, `INSURANCE_CLAIM_PAYOUT`) and the product service crashes before updating its local table, a retry must not double-debit or double-credit.
  - **Mitigation**: Deterministic idempotency key per product operation (`{operation}:{idem_key}` scoped under `P:{domain}:{caller}`) sent to Core `/core/v1/movements`; on replay, Core returns `replayed: true` with the original `MovementRecord` (`transfer_id`, `status`, `occurred_at`), and product handlers reconcile their state idempotently before returning.
- **SQL migration ordering**: `0025_installment.sql` and `0026_insurance.sql` are strictly disjoint and independent; `mydata` read queries reference `installment_contract` and `insurance_policy`, so `mydata` integration tests run after both migrations are applied.
- **Zero-decimal & comment-ratchet enforcement**: Every worker brief explicitly bans floating-point/decimal types and code comments; Coordinator verifies `git diff` and `comment-ratchet` before committing.

## Rollback

Revert the single squash commit on `main` (or drop the unmerged `change/mydata-tier1-services` branch); no existing Core tables or existing endpoints are altered in a breaking way.

## Expected Byproducts and Cleanup

- **Worktree**: `/Users/ckh/repos/saltation-mydata-tier1-services` on branch `change/mydata-tier1-services` — task-owned; retain through PR merge and remove cleanly afterward.
- **Verification evidence**: `.evidence/<run>/evidence.json` inside the worktree — ignored by Git; retain until PR merge for review reference.
- **Docker / Oracle test containers**: Isolated Compose/Oracle integration test containers if started during `repo.py verify --full` — cleaned up by the test harness after verification.
