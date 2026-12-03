# Plan: Durable Product-Operation Recovery Coordinator, Typed Core RPC Errors, and Pension Rollover-Recovery Pilot

## Goal

Eliminate the post-rollover recovery gap diagnosed in the post-Core-split audit:
1. Replace string-matched HTTP status decoding in `CoreClient` / `product_movement` with a typed Core movement RPC error model that cleanly separates `Invalid`, `Conflict`, `ClosedBusinessDay`, `Busy`, `Unauthorized`, and `Config`/`Transport`.
2. Add a reusable durable product-operation coordinator in `bank/src/shared/product_movement.rs` (`lookup`, `matches_command`, `execute_or_recover`) that:
   - On retry (`is_retry = true`), checks `lookup` first so an already-committed Core movement recovers cleanly **even after business-day rollover** without being rejected by `admitted_command`.
   - Validates recovered `MovementRecord` fields against the prepared `MovementCommand` (`Conflict` on mismatch).
   - On ambiguous dispatch (`Busy` / transport error), performs a single scoped `lookup` recovery check and returns `Busy` if not found — **never releasing a reservation on a lookup miss alone**.
   - On `ClosedBusinessDay` (Core's rollover barrier guarantees all in-flight postings for `<= rolled_through` drained before advancing `rolled_through`) combined with `lookup == None`, returns `DispatchOutcome::ClosedDayNotPosted` so the product service can definitively resolve a pre-dispatch orphaned reservation as rejected (`{"movement_rejected":true}`) with zero postings and unblock subsequent operations.
3. Pilot the coordinator in `bank/src/features/pension/mod.rs` (preserving existing Oracle schema, key derivation, response envelopes, and zero-amount opens), while keeping `product_movement::execute` backward-compatible for the other 4 product domains until Phase 4 (`product-operation-adoption`).
4. Prove the protocol with truly independent Service and Core `AppState`s (separate `Clock::init` vs `Clock::init_readonly`, separate HTTP listener) in `bank/tests/mydata_tier2.rs`, including Astra's first acceptance demonstration: commit a pension debit in Core, interrupt Service before `finish`, roll the business date, restart Service, recover the original operation (1 posting, 1 pension transaction, original timestamp, no pending lock), and succeed on a subsequent operation on the same pension.

## Shared Interface Contract (Pinned for Parallel Units)

- In `bank/src/core_rpc/mod.rs`:
  - Core server `post_movement`: when `business_date(command.now) <= ticket.rolled_through`, return `503 Service Unavailable` with response header `x-core-closed-day: 1` (preserving existing 503 status while making closed-day unambiguous).
  - `pub enum CoreMovementRpcError { Invalid, Conflict, ClosedBusinessDay, Busy, Unauthorized, Config(String) }`
  - `CoreClient::post_movement_typed(&self, request_id: &str, stats: &RequestStats, command: &movements::MovementCommand, product_token: &str) -> Result<movements::MovementResponse, CoreMovementRpcError>`
  - Keep existing `CoreClient::post_movement` and `CoreClient::get_movement` working cleanly.
- In `bank/src/shared/product_movement.rs`:
  - `pub enum DispatchOutcome { Recorded(MovementRecord), ClosedDayNotPosted }`
  - `pub fn matches_command(record: &MovementRecord, command: &MovementCommand) -> bool`
  - `pub async fn lookup(state: &AppState, stats: &RequestStats, request_id: &str, domain: &str, caller_id: &str, key: &str) -> Result<Option<MovementRecord>, MovementError>`
  - `pub async fn execute_or_recover(state: &AppState, stats: &RequestStats, command: MovementCommand, is_retry: bool) -> Result<DispatchOutcome, MovementError>`
  - Keep `pub async fn execute(state: &AppState, stats: &RequestStats, command: MovementCommand) -> Result<MovementResponse, MovementError>` backed by `post_movement_typed` (no string matching).

## Execution Route

2 parallel Astra Low (`gpt-6.2-astra --effort low`) workers on disjoint files, followed by coordinator mechanical acceptance, local per-unit commits, full Oracle verification (`repo.py verify --change product-operation-recovery --full`), and independent read-only Astra Low review (`review.md`).

## Order of Work

### Unit 1 — Typed Core Movement RPC & Durable Coordinator (disjoint files)
- **Files**:
  - `bank/src/core_rpc/mod.rs`
  - `bank/src/core_rpc/movements.rs`
  - `bank/src/shared/product_movement.rs`
- **Changes**:
  - Add `CLOSED_DAY_HEADER` (`x-core-closed-day`) in `bank/src/core_rpc/mod.rs` when `post_movement` rejects a command with `business_date(now) <= ticket.rolled_through`.
  - Add `CoreMovementRpcError` and `CoreClient::post_movement_typed` decoding 400/422 -> `Invalid`, 409 -> `Conflict`, 401/403 -> `Unauthorized`, 503 + `x-core-closed-day: 1` -> `ClosedBusinessDay`, 503 or timeout/connect -> `Busy`, other -> `Config`.
  - Implement `DispatchOutcome`, `matches_command`, `lookup`, and `execute_or_recover` in `bank/src/shared/product_movement.rs`, handling both split (`CoreClient`) and combined (`state.clock.snapshot()` / `movements::lookup` + `movements::execute`) modes with zero string matching.
  - Add unit tests in `bank/src/core_rpc/mod.rs` and `bank/src/shared/product_movement.rs` covering:
    - typed error decoding (400, 409, 403, 503 transient vs 503 `x-core-closed-day: 1`)
    - `matches_command` positive and field-mismatch cases
    - `execute_or_recover` transient `Busy` + lookup miss returning `DbError::Busy` (never `ClosedDayNotPosted`)
    - `execute_or_recover` `ClosedBusinessDay` + lookup miss returning `ClosedDayNotPosted`
    - `execute_or_recover` `is_retry = true` + lookup hit returning `Recorded` without hitting `post_movement`
- **Proof**: `CARGO_BUILD_JOBS=1 cargo test --manifest-path bank/Cargo.toml --locked --lib core_rpc product_movement`.

### Unit 2 — Pension Rollover-Recovery Pilot & Independent Split-Process Tests (disjoint files)
- **Files**:
  - `bank/src/features/pension/mod.rs`
  - `bank/tests/mydata_tier2.rs`
- **Changes**:
  - Add `is_retry: bool` to `Prepared` in `bank/src/features/pension/mod.rs` (`saved.is_some()`).
  - Route `pension::process` through `product_movement::execute_or_recover(&state, &stats, command, p.is_retry).await`:
    - `DispatchOutcome::Recorded(record)` -> `finish(..., Some(record), false)`
    - `DispatchOutcome::ClosedDayNotPosted` -> `finish(..., None, true)` which records `{"movement_rejected":true}` on `pension_operation` under the `OPERATION` lock and commits without mutating `pension_account` or inserting `pension_transaction`.
  - Preserve zero-amount `Open` (skips movement dispatch, calls `finish(..., None, false)`).
  - Add an independent split-process recovery integration test in `bank/tests/mydata_tier2.rs` (separate Core `AppState` with `Clock::init` on its own HTTP listener, separate Service `AppState` with `Clock::init_readonly` pointing at Core — never cloned from Core's `AppState`) covering:
    1. **Core commit -> Service crash before `finish` -> business-day rollover -> Service restart -> matching retry**: returns 200 OK, exactly 1 ledger posting (`transfer`), 1 `pension_transaction`, original `decided_at` preserved, no pending `pension_operation`, and a subsequent `contribute` or `withdraw` on the same pension succeeds.
    2. **Same-day crash after Core commit before `finish`**: matching retry recovers; changed-body retry with same `idempotency_key` returns `409 CONFLICT`; competing new key while pending returns `409 CONFLICT`.
    3. **Pre-dispatch Service crash -> business-day rollover -> Service restart -> matching retry**: resolves cleanly as `{"movement_rejected":true}`, 0 postings, 0 `pension_transaction` rows, no pending reservation, and a subsequent operation on the same pension succeeds.
- **Proof**: `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --locked --test mydata_tier2 -- -D warnings` and `scripts/dev/it-oracle.sh mydata-tier2`.

## Risks and Rollback

- **Risk**: Releasing a reservation on `ClosedDayNotPosted` could be unsafe if Core ever admitted a late posting for a closed date.
  - **Mitigation**: Core's `Clock::rollover` drains all in-flight admitted Core tickets before advancing `rolled_through`, and `admitted_command` rejects all commands with `business_date(now) <= rolled_through` before `movements::execute`. Therefore `ClosedBusinessDay` + `lookup == None` is provably safe.
- **Risk**: Independent `Clock::init` + `Clock::init_readonly` in the same Oracle schema during `mydata_tier2` could leave the shared clock advanced past the test suite's expected date.
  - **Mitigation**: Restore or isolate clock state cleanly (or test rollover using the test harness's existing clock reset helper) so subsequent tests in `backfill-contracts` and `live-contracts` are unaffected.
- **Rollback**: Revert the single squash commit on `main`.

## Expected Byproducts and Cleanup

- `.evidence/<run>/evidence.json` (gitignored, retained for PR evidence).
- Worktree `/Users/ckh/repos/saltation-product-operation-recovery` (retained until after PR merge and owner-approved cleanup).
