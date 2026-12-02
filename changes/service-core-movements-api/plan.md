# Add generic idempotent Core RPC movements API for external product domains

## Summary

Implement the slim-core generic money-movement contract (`POST /core/v1/movements` and `GET /core/v1/movements/{key}`) on `bank-core` so future external product domains outside `core` (such as extended loans and insurance) can own their own underwriting, contracts, and schedules while delegating actual `debit`, `credit`, and `transfer` ledger postings idempotently to `bank-core` without touching existing Open Banking `/v2.0` customer endpoints or existing deposit/loan composite transactions:

- **Schema & Ledger**: Add idempotent Oracle migration `0023_product_movements.sql` extending `transfer.kind` (`transfer_kind_ck`) with `'product_debit'`, `'product_credit'`, and `'product_transfer'`, and add matching `Kind::{ProductDebit, ProductCredit, ProductTransfer}` variants with strict leg-shape enforcement in `bank/src/shared/ledger/mod.rs`.
- **Generic Movements Core RPC**:
  - `POST /core/v1/movements`: authenticated via `X-Core-Token`, guarded by `tracked_admission` + `ClockTicket` + stale `business_date` (`503`) + detached `tokio::spawn` cancellation safety + N-12 `StatementStats` on both success and DB errors. Accepts typed `debit | credit | transfer` commands with positive KRW amount (`1..=999_999_999_999`), closed `MovementReason` allowlist paired with allowed movement kinds, `product_domain`, `product_ref`, `idempotency_key`, and validated `PRODUCT_SERVICE` caller identity (rejecting non-product callers from arbitrary `credit`). Derives idempotency scope server-side (`P:{product_domain}:{caller_id}`) so it cannot collide with `C:*` or `ATM:*` scopes. Atomically locks accounts in deterministic `account_id` order, validates `ACTIVE` status and sufficient balance, posts via `ledger::post`, persists a versioned immutable `MovementRecord` in `transaction_request.response_json`, and emits `product.movement` + `request.completed` outbox events.
  - `GET /core/v1/movements/{key}`: authenticated via `X-Core-Token`, scoped strictly to the server-derived `P:{product_domain}:{caller_id}` namespace, returning the immutable stored `MovementRecord` (`200`) or `404` if absent.
  - Exposes typed `CoreClient::post_movement` and `CoreClient::get_movement` helpers.

Rejected alternative: reusing `/core/v1/transfers/execute` for external product credits/debits would force product domains to spoof customer-initiated transfers and would lack single-leg `credit`/`debit` semantics for loan disbursements and insurance claims/premiums.

## Files and components that change

- `bank/migrations/0023_product_movements.sql`, `bank/src/shared/db/migrations.rs`, & `bank/tests/migrations.rs`:
  - Idempotently updates `transfer_kind_ck` to allow `'product_debit'`, `'product_credit'`, and `'product_transfer'`, widens idempotency scope/key columns as needed, registers migration `23`, and updates migration-version assertions in `bank/tests/migrations.rs` from `22` to `23`.
- `bank/src/shared/ledger/mod.rs` & `bank/src/features/daily_close/sql/transfers.sql`:
  - Adds `Kind::ProductDebit`, `Kind::ProductCredit`, and `Kind::ProductTransfer` with `check_shape` enforcement (`1` debit leg, `1` credit leg, or `2` zero-sum legs), matching daily-close reconciliation shapes in `daily_close/sql/transfers.sql`, and unit tests.
- `bank/src/core_rpc/movements.rs`, `bank/src/core_rpc/sql/*`, `bank/src/core_rpc/mod.rs`:
  - Implements typed movement request/response/record structs, reason-to-kind authorization rules, canonical SHA-256 idempotency hashing, Oracle account lookup/lock/ledger/outbox execution, `POST /core/v1/movements`, `GET /core/v1/movements/{key}`, and `CoreClient` methods.
  - Adds unit tests for kind/reason validation, caller authorization, scope derivation, and canonical hash determinism.
- `contracts/codes/event-types.json`, `contracts/schemas/event-payloads.schema.json`, & `scripts/ops/test_event_contracts.py`:
  - Catalogs the `product.movement` outbox event type, defines its JSON Schema payload contract, and adds contract fixtures so `ops-event-contracts` passes.
- `bank/tests/listeners.rs`:
  - Extends the real two-OS-process (`core` + `service`) integration proof to exercise `POST /core/v1/movements` (`credit`, `debit`, `transfer`), idempotent replay, conflict (`409`), insufficient-balance rejection, `GET /core/v1/movements/{key}` lookup, and cross-scope isolation (`404`).

## Order of work

1. Delegate implementation to `gpt-6.2-astra` (`low` effort) strictly within `write_scope` (zero new Rust/SQL comments per `comment-ratchet` — except required `--` SQL statement headers matching existing `bank/src/**/sql/*.sql` conventions only if required, otherwise zero comments in Rust).
2. Re-inspect diffs and run `scripts/dev/ci-rust.sh fmt`, `clippy`, `test`, and focused Oracle tests (`migrations`, `listeners`, `daily_close`).
3. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-movements-api --full` (29/29 checks), and run an independent read-only review with `gpt-6.2-astra` (`low`).

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-movements-api` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes via `.evidence/mac-verification/`.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

`rust-fmt`, `rust-clippy`, `rust-unit`, `oracle-integration` (`migrations`, `listeners`, `daily_close`, `outbox`, `observability`, `generator-*`), `mobile-browser-dates`, and all 29 gates in `repo.py verify --full`.

## Risks and mitigations

- **Daily close & ledger balance integrity**: All `product_debit`, `product_credit`, and `product_transfer` postings go exclusively through `ledger::post`, keeping `account.balance`, `account_transaction.balance_after`, and `daily_close` reconciliation invariant (`0` mismatches).
- **Idempotency & scope isolation**: Server-derived `P:{product_domain}:{caller_id}` scopes prevent any collision with customer (`C:*`) or ATM (`ATM:*`) idempotency keys, and `GET /core/v1/movements/{key}` enforces the same derived scope.
- **No accidental exposure on public/generator listeners**: New routes live strictly on the private `core_rpc` router behind `X-Core-Token` (zero exposure on `:8080` or `:8081`).

## Rollback or recovery

Revert the commit(s) on `change/service-core-movements-api`. Note: migration `0023_product_movements.sql` is an additive CHECK constraint relaxation on `transfer.kind` and remains backwards-compatible with existing data and code.

## Open questions

None for adding the generic Core RPC movements contract.
