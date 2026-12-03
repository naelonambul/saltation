# Plan: Route MyData Oracle Tests, Enforce Build/Unsafe Invariants, and Close OpenAPI/Bronze Contract Drift

## Goal

Execute Phases 1 & 2 of the post-Core-split refactoring roadmap (`mydata-verification-routing` + `mydata-contract-conformance`) in one cohesive, low-risk packet:
1. Close the Oracle verification routing hole so `mydata_tier1` and `mydata_tier2` run in `scripts/dev/it-oracle.sh all`, update `populated_admin_upgrade` to validate upgrades through current head (`MIGRATIONS.len()`), propagate `CARGO_BUILD_JOBS=1` across generator CI and `bank/Dockerfile`, and enforce `#![forbid(unsafe_code)]` in `generator/`.
2. Close measurable contract drift across OpenAPI (`mydata.yaml`), JSON Schema (`event-payloads.schema.json`), Core movement payload validation (`bank/src/core_rpc/movements.rs`), generator boundary tests (`generator/tests/boundaries/bank.rs`), real-response contract assertions (`bank/tests/mydata_tier1.rs`, `bank/tests/mydata_tier2.rs`), and Bronze event ingestion (`pipelines/tests/test_bronze_yarn.py`, `scripts/ops/test_event_contracts.py`).
3. Reconcile the stale "Python synthetic generator" wording in `spec.md` line 5 with the unified Rust generator baseline.

## Execution Route

Parallel worker delegation (4 disjoint units, all Astra Low `gpt-6.2-astra --effort low`), followed by coordinator mechanical acceptance, local commit per unit, independent read-only Astra Low review (`review.md`), and full verification (`repo.py verify --change mydata-verification-and-contracts --full`).

## Order of Work (Parallelizable Units)

### Unit 1 — Oracle Verification Routing & Build Jobs (disjoint files)
- **Files**:
  - `scripts/dev/it-oracle.sh`
  - `scripts/dev/ci-generator.sh`
  - `bank/Dockerfile`
  - `bank/tests/migrations.rs`
- **Changes**:
  - Add `mydata-tier1)` (`cargo_test mydata_tier1`) and `mydata-tier2)` (`cargo_test mydata_tier2`) to `run_target()` in `scripts/dev/it-oracle.sh`, and add `mydata_tier1 mydata_tier2` to both `backfill-contracts` and `live-contracts` phases in `all`.
  - Default `CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"` in `scripts/dev/ci-generator.sh` (both `run()` and `docker build --build-arg`).
  - Add `ARG CARGO_BUILD_JOBS=1` and `CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS"` to `bank/Dockerfile`'s release build step.
  - Update `populated_admin_upgrade` in `bank/tests/migrations.rs` so it asserts migrating a populated v20 schema cleanly through current head (`MIGRATIONS.len() as i64`, expected applied count `(MIGRATIONS.len() - 20) as usize`), preserving all existing token, customer/account/transfer row, and admin schema object assertions.
- **Proof**: `bash -n scripts/dev/it-oracle.sh scripts/dev/ci-generator.sh` and `cargo check --manifest-path bank/Cargo.toml --test migrations`.

### Unit 2 — Generator Unsafe Prohibition & OpenAPI Boundary Coverage (disjoint files)
- **Files**:
  - `generator/Cargo.toml`
  - `generator/src/lib.rs`
  - `generator/src/main.rs`
  - `generator/tests/boundaries/bank.rs`
- **Changes**:
  - Add `[lints.rust]` with `unsafe_code = "forbid"` in `generator/Cargo.toml`, and `#![forbid(unsafe_code)]` at the top of `generator/src/lib.rs` and `generator/src/main.rs`.
  - Extend `operation_methods_paths_and_accepted_statuses_match_openapi` in `generator/tests/boundaries/bank.rs` to load all 6 MyData/product OpenAPI documents (`mydata.yaml`, `installment.yaml`, `insurance.yaml`, `savings.yaml`, `investment.yaml`, `pension.yaml`) and verify all 18 MyData generator operations' HTTP method, path template, and accepted status codes against those OpenAPI specs.
- **Proof**: `scripts/dev/ci-generator.sh lint` and `scripts/dev/ci-generator.sh test`.

### Unit 3 — OpenAPI / Event Schema / Core Digit Validation & Real-Response Contract Tests (disjoint files)
- **Files**:
  - `contracts/openapi/mydata.yaml`
  - `contracts/schemas/event-payloads.schema.json`
  - `bank/src/core_rpc/movements.rs`
  - `bank/tests/mydata_tier1.rs`
  - `bank/tests/mydata_tier2.rs`
- **Changes**:
  - Update `contracts/openapi/mydata.yaml` `/mydata/v1/institutions` `services` enum to include all 8 emitted identifiers: `[DEMAND, TERM, LOAN, INSTALLMENT, INSURANCE, SAVINGS, INVESTMENT, PENSION]`.
  - Tighten `contracts/schemas/event-payloads.schema.json` `$defs["product.movement"]`:
    - `balances_after`: `{"type": "object", "additionalProperties": {"type": "integer"}}`
    - `source_account_no` and `target_account_no`: keep `["string", "null"]` with `"pattern": "^[0-9]{1,16}$"` (applied when string).
  - Update `MovementCommand::valid_payload` in `bank/src/core_rpc/movements.rs` so non-null `source_account_no` and `target_account_no` require `1..=16` ASCII digits (`bytes().all(|b| b.is_ascii_digit())`), with a unit test rejecting non-digit account numbers.
  - Add real-response contract validation in `bank/tests/mydata_tier1.rs` / `bank/tests/mydata_tier2.rs` asserting that the live `/mydata/v1/institutions` JSON response's `services` entries are a subset of (and match) the enum declared in `contracts/openapi/mydata.yaml`.
- **Proof**: `python3 scripts/ops/test_event_contracts.py` and `cargo test --manifest-path bank/Cargo.toml --lib core_rpc::movements`.

### Unit 4 — Cross-Boundary Bronze + Event-Contract Verification (disjoint files)
- **Files**:
  - `scripts/ops/test_event_contracts.py`
  - `pipelines/tests/test_bronze_yarn.py`
- **Changes**:
  - Add negative schema tests in `scripts/ops/test_event_contracts.py` verifying `product.movement` rejects non-integer `balances_after` values and non-digit `source_account_no`/`target_account_no`.
  - Add tests in `pipelines/tests/test_bronze_yarn.py` feeding both `product.movement` fixtures (`DONE` and `REJECTED`, plus Tier 2 reasons such as `SAVINGS_CONTRIBUTION` / `PENSION_PAYOUT`) through `parse_envelope` and verifying parsed `event_type`, `channel`, `outcome`, and raw JSON preservation.
- **Proof**: `python3 -m unittest discover -s scripts/ops -p 'test_event_contracts.py'` and `python3 -m unittest discover -s pipelines/tests -p 'test_bronze_yarn.py'`.

### Coordinator Step — Baseline Spec Sync, Review & Full Verification
- Copy approved `changes/mydata-verification-and-contracts/spec.md` to root `spec.md`.
- Run `python3 scripts/oracle_pr_route.py --local-change mydata-verification-and-contracts` and `python3 scripts/repo.py verify --change mydata-verification-and-contracts --full`.
- Conduct independent read-only Astra Low review against `REVIEW.md` and commit `changes/mydata-verification-and-contracts/review.md`.
- Re-run `repo.py verify --change mydata-verification-and-contracts --full` on final HEAD.

## Risks and Rollback

- **Risk**: `mydata_tier1` and `mydata_tier2` running inside `it-oracle.sh all` may uncover test isolation or state-leakage issues when run in the same Oracle schema alongside other contract tests.
  - **Mitigation**: Run full `oracle-integration` locally before review; if either test mutates shared global state, fix test isolation inside `bank/tests/mydata_tier1.rs` or `bank/tests/mydata_tier2.rs` (both in `write_scope`).
- **Risk**: Tightening `source_account_no`/`target_account_no` to digits in `MovementCommand::valid_payload` could break any synthetic unit test using non-digit account numbers.
  - **Mitigation**: Run full `bank` unit & integration tests and ensure all fixtures use valid `1..=16`-digit account strings.
- **Rollback**: Revert the single squash commit on `main` (or drop `change/mydata-verification-and-contracts` before merge).

## Expected Byproducts and Cleanup

- `.evidence/<run>/evidence.json` created by `repo.py verify` (gitignored, retained for review & PR evidence).
- Worktree `/Users/ckh/repos/saltation-mydata-verification-and-contracts` (retained until after PR merge and owner-approved cleanup).
- Ephemeral Docker containers/volumes created by `it-oracle.sh` and `ci-generator.sh` (cleaned up automatically by the scripts on exit).
