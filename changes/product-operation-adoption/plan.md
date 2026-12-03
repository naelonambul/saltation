# Plan: Adopt Rollover-Safe Product Operation Recovery Across Savings, Insurance, Investment, and Installment

## Goal

Complete Phase 4 (`product-operation-adoption`) of the post-Core-split refactoring roadmap by porting the remaining four product domains (`savings`, `insurance`, `investment`, `installment`) onto the proven `product_movement::execute_or_recover` coordinator established in Phase 3 (`product-operation-recovery`, PR #112):
1. Every product movement across all 5 domains (`pension`, `savings`, `insurance`, `investment`, `installment`) recovers committed Core movements across business-day rollover, handles ambiguous `Busy`/`Transport` via scoped lookup without releasing reservations, and resolves definitive `ClosedDayNotPosted` pre-dispatch reservations cleanly.
2. Preserve all existing Oracle schemas, SQL statements, key derivations, caller IDs, scopes, response envelopes, local-only investment trades (`BUY`/`SELL`), zero-amount opens/closes, and installment schedule allocation.
3. Remove the retired legacy `product_movement::execute` wrapper once all 4 domains migrate to `execute_or_recover` (zero remaining callers).
4. Add independent split-Core rollover-recovery integration tests covering all four newly adopted domains across `bank/tests/mydata_tier1.rs` (`installment`, `insurance`) and `bank/tests/mydata_tier2.rs` (`savings`, `investment`).

## Execution Route

- **Wave 1 (4 parallel Astra Low workers on disjoint files)**:
  - Unit 1 (`savings`): `bank/src/features/savings/mod.rs`
  - Unit 2 (`insurance`): `bank/src/features/insurance/mod.rs`
  - Unit 3 (`investment`): `bank/src/features/investment/mod.rs`
  - Unit 4 (`installment`): `bank/src/features/installment/mod.rs`
- **Wave 2 (2 parallel Astra Low workers + coordinator cleanup on disjoint files)**:
  - Unit 5 (Tier 1 rollover recovery tests): `bank/tests/mydata_tier1.rs`
  - Unit 6 (Tier 2 rollover recovery tests + remove unused `product_movement::execute`): `bank/tests/mydata_tier2.rs`, `bank/src/shared/product_movement.rs`
- Coordinator mechanical acceptance, local per-unit commits, `repo.py verify --change product-operation-adoption --full`, independent read-only Astra Low review (`review.md`), and final HEAD `--full` verification.

## Order of Work

### Unit 1 — Savings Adoption (`bank/src/features/savings/mod.rs`)
- Track `is_retry: bool` (`saved.is_some()`) on `Prepared`.
- Replace `product_movement::execute` with `product_movement::execute_or_recover(&state, &stats, command, p.is_retry).await`.
- Map `DispatchOutcome::Recorded(record)` -> `(Some(record), false)` and `DispatchOutcome::ClosedDayNotPosted` -> `(None, true)`.
- Update `finish` so `closed_day_rejected` records `{"movement_rejected":true}` under the `OPERATION` lock without mutating `savings_plan` or `savings_schedule`, while preserving zero-amount close/payout behavior and replay.
- **Proof**: `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --locked --lib -- -D warnings`.

### Unit 2 — Insurance Adoption (`bank/src/features/insurance/mod.rs`)
- Track `is_retry: bool` (`saved.is_some()`) on `Prepared`.
- Replace `product_movement::execute` with `product_movement::execute_or_recover(&state, &stats, command, p.is_retry).await`.
- Map `DispatchOutcome::Recorded(record)` -> `(Some(record), false)` and `DispatchOutcome::ClosedDayNotPosted` -> `(None, true)`.
- Update `finish` so `closed_day_rejected` records `{"movement_rejected":true}` under the `OPERATION` lock without mutating `insurance_policy`, `insurance_premium_bill`, or `insurance_claim`, while preserving zero-movement paths and replay.
- **Proof**: `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --locked --lib -- -D warnings`.

### Unit 3 — Investment Adoption (`bank/src/features/investment/mod.rs`)
- Track `is_retry: bool` (`saved.is_some()`) on `Prepared`.
- Replace `product_movement::execute` with `product_movement::execute_or_recover(&state, &stats, command, p.is_retry).await`.
- Map `DispatchOutcome::Recorded(record)` -> `(Some(record), false)` and `DispatchOutcome::ClosedDayNotPosted` -> `(None, true)`.
- Update `finish` so `closed_day_rejected` records `{"movement_rejected":true}` under the `OPERATION` lock without mutating `investment_account` or `investment_holding`, while preserving zero-amount `Open` and local-only `BUY`/`SELL` trades (which never call Core).
- **Proof**: `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --locked --lib -- -D warnings`.

### Unit 4 — Installment Adoption (`bank/src/features/installment/mod.rs`, `bank/src/features/installment/sql/**`, `bank/migrations/0031_installment_open_recovery.sql`, `bank/src/shared/db/migrations.rs`)
- Add re-runnable migration `0031_installment_open_recovery.sql` (registered in `migrations.rs`) adding `decided_at TIMESTAMP(6) WITH TIME ZONE` and `rejected NUMBER(1) DEFAULT 0 NOT NULL` to `installment_open_request` (ignoring `ORA-01430`).
- Track `is_retry: bool` and original `decided_at` / `occurred_at` on BOTH `open` (`installment_open_request`) and `repay` (`installment_repayment`).
- Replace both `product_movement::execute` calls (disbursement on `open` and repayment on `repay`) with `product_movement::execute_or_recover(&state, &stats, command, is_retry).await` using the persisted decision timestamp.
- Handle `DispatchOutcome::Recorded(record)` (both `DONE` and `REJECTED`) and `DispatchOutcome::ClosedDayNotPosted` cleanly by durably marking `rejected = 1` on `installment_open_request` / `installment_repayment`, replaying `409 Conflict` on any subsequent retry of the rejected key without re-dispatching, and leaving fresh keys unblocked.
- **Proof**: `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --locked --lib -- -D warnings`.

### Unit 5 — Tier 1 Split-Core Rollover Recovery Tests (`bank/tests/mydata_tier1.rs`)
- Add independent Core (`Clock::init`) + Service (`Clock::init_readonly`) rollover-recovery integration test(s) covering ALL four Tier 1 operations: `installment` (`open` + `repay`) and `insurance` (`premium` + `claim`):
  - Post-Core-commit crash before `finish` -> business-day rollover -> fresh Service restart -> matching retry recovers with 1 posting, 1 domain record, cleared pending lock, and follow-up operation succeeds.
  - Pre-dispatch crash -> business-day rollover -> fresh Service restart -> matching retry resolves as rejected (`409`) with 0 postings, cleared pending lock, and follow-up operation succeeds (and for `installment::open`, retrying the unposted key a second time still returns `409` with 0 postings and 0 contracts).
  - Unconditional clock restoration in parent process (matching `mydata_tier2.rs` pattern).
- **Proof**: `scripts/dev/it-oracle.sh mydata-tier1`.

### Unit 6 — Tier 2 Split-Core Rollover Recovery Tests & Cleanup (`bank/tests/mydata_tier2.rs`, `bank/src/shared/product_movement.rs`)
- Extend `mydata_tier2.rs` rollover-recovery coverage to prove ALL four Tier 2 adopted operations: `savings` (`contribute` + `close`) and `investment` (`deposit` + `withdraw`, plus local-only `BUY` trade unaffected) under the same independent Core/Service pre-rollover + post-rollover crash scenarios (both posted and unposted + follow-up operation succeeds).
- Remove the retired `product_movement::execute` wrapper in `bank/src/shared/product_movement.rs` (zero remaining callers) and verify all unit tests pass.
- **Proof**: `scripts/dev/it-oracle.sh mydata-tier2` and `CARGO_BUILD_JOBS=1 cargo test --manifest-path bank/Cargo.toml --locked --lib product_movement`.

## Risks and Rollback

- **Risk**: `installment` uses `installment_open_request` and `installment_repayment` (`transfer_id IS NULL AND rejected = 0`) instead of a uniform `*_operation` table; mishandling `ClosedDayNotPosted` could leave a stale pending row.
  - **Mitigation**: Preserve exact existing `REJECTED` SQL finalization paths in `installment` for `ClosedDayNotPosted`, and prove both posted and unposted rollover recovery in live Oracle `mydata_tier1`.
- **Rollback**: Revert the single squash commit on `main`.

## Expected Byproducts and Cleanup

- `.evidence/<run>/evidence.json` (gitignored, retained for PR evidence).
- Worktree `/Users/ckh/repos/saltation-product-operation-adoption` (retained until after PR merge and owner-approved cleanup).
