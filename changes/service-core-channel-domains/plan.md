# Route ATM, card payment, and inbound deposit operations through Core RPC

## Summary

Move the remaining three channel/generator money-movement domains (`atm`, `cards`, and `inbound`) across the private Core HTTP/JSON RPC boundary (`bank/src/core_rpc/mod.rs`) so that **100% of ledger writes and money-movement commits** execute exclusively inside the `bank-core` (`SALTATION_ROLE=core`) process:

- **ATM (`bank/src/features/atm/`)**: Keep ATM session open/end, PIN verification, and session expiry (`mod.rs`) on `service` (`8081` generator listener). Move ATM balance inquiry, cash withdrawal, and cash deposit execution (`operations.rs` -> `core.rs`) behind Core RPC (`POST /core/v1/atm/balance`, `POST /core/v1/atm/cash`).
- **Cards (`bank/src/features/cards/`)**: Keep card issuance (`mod.rs`), input validation, and FX calculation (`fx.rs`) on `service`. Move card authorization & account debit execution (`payment.rs` -> `core.rs`) behind Core RPC (`POST /core/v1/cards/payments`).
- **Inbound (`bank/src/features/inbound/`)**: Keep OAuth client-credentials token issuance (`/oauth/2.0/token`) and request validation on `service`. Move inbound external transfer credit execution (`mod.rs` -> `core.rs`) behind Core RPC (`POST /core/v1/inbound/deposits`).

Every new Core RPC route is gated by `X-Core-Token`, acquires the F-26 `ClockTicket` (`state.clock.enter().await`) with `business_date(now) <= ticket.rolled_through` stale-date rejection (`503`), merges Core N-12 SQL telemetry (`StatementStats`) into the service request stats, and executes mutations inside detached `tokio::spawn(async move { let _ticket = ticket; ... }).await` for cancellation safety.

Rejected alternative: leaving `atm`/`cards`/`inbound` writing directly to Oracle from `service` would split ledger commit ownership across both processes and bypass `bank-core`'s F-26 rollover barrier during generator traffic.

## Files and components that change

- `bank/src/features/atm/core.rs`, `bank/src/features/atm/operations.rs`, `bank/src/features/atm/mod.rs`:
  - Extract typed ATM balance and cash (withdraw/deposit) Core commands and responses into `atm/core.rs`.
  - Keep session/header parsing, validation, outcome annotation, and wire JSON rendering in `atm/operations.rs`, delegating Oracle ledger/outbox/idempotency execution through `state.core_client`.
  - Keep `atm/mod.rs` session lifecycle (`open`, `end`, `expiry`) intact on `service`.
- `bank/src/features/cards/core.rs`, `bank/src/features/cards/payment.rs`, `bank/src/features/cards/mod.rs`:
  - Extract typed card payment authorization & ledger debit execution into `cards/core.rs`.
  - Keep client auth, FX/input validation (`fx.rs`), outcome annotation, and wire JSON rendering in `cards/payment.rs`, delegating execution through `state.core_client`.
  - Keep card issuance in `cards/mod.rs` on `service`.
- `bank/src/features/inbound/core.rs`, `bank/src/features/inbound/mod.rs`:
  - Extract typed inbound deposit credit execution into `inbound/core.rs`.
  - Keep `/oauth/2.0/token`, client auth, request validation, outcome annotation, and wire JSON rendering in `inbound/mod.rs`, delegating deposit execution through `state.core_client`.
- `bank/src/core_rpc/mod.rs`:
  - Add 4 authenticated Core RPC endpoints (`POST /core/v1/atm/balance`, `POST /core/v1/atm/cash`, `POST /core/v1/cards/payments`, `POST /core/v1/inbound/deposits`) plus corresponding `CoreClient` methods.
  - Guard all 4 endpoints with `state.clock.enter().await` + stale `business_date` check (`503`), merge N-12 `StatementStats` on all responses, and wrap the 3 mutation handlers in detached `tokio::spawn` holding `ClockTicket`.
- `bank/tests/listeners.rs`:
  - Extend the real two-OS-process (`core` + `service`) integration test to verify ATM cash/balance, card payment, and inbound deposit flow end-to-end across the Core RPC boundary.

## Order of work

1. Delegate implementation to `gpt-6.2-astra` (`low` effort) within `write_scope` (zero new Rust comments per `comment-ratchet`).
2. Re-inspect diffs and run `scripts/dev/ci-rust.sh fmt`, `clippy`, `unit`, and focused Oracle integration tests (`atm`, `cards`, `inbound`, `listeners`, `generator-cards`, `generator-behavior`).
3. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-channel-domains --full` (29/29 checks), and run an independent read-only review with `gpt-6.2-astra` (`low`).

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-channel-domains` holds source, local commits, and approval artifacts.
- Reuses stopped Compose project `saltation-it-service-core-transfer-result` and its private Oracle/MongoDB volumes via `.evidence/mac-verification/`.
- Task-local ignored overrides and verification logs stay in `.evidence/`.

## Tests and proof

`rust-fmt`, `rust-clippy`, `rust-unit`, `oracle-integration` (`atm`, `cards`, `inbound`, `listeners`, `observability`, `generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios`, `generator-lifecycle`), `mobile-browser-dates`, and all 29 gates in `repo.py verify --full`.

## Risks and mitigations

- **Exact wire & FDS event parity**: Keep `atm.operation`, `card.authorization`, `transfer.completed`, and `request.completed` outbox event payloads, idempotency replay/conflict semantics, HTTP status codes, and `outcome::annotate` fields byte-for-byte identical.
- **ATM session & terminal validation**: Preserve the exact lock/validation order (`lock_session`, `lock_terminal`, `operation_account`, daily/per-tx ATM limits) inside `atm/core.rs` so expired/ended sessions and limit rejections behave identically under rollover and concurrency.
- **Zero duplicate `request.completed` events**: Preserve existing `transaction_request` / `request.completed` ownership so Core commits `request.completed` on handled executions while Service only records rejections that happen before Core RPC.

## Rollback or recovery

Revert the commit(s) on `change/service-core-channel-domains` to restore direct-DB execution in `atm/operations.rs`, `cards/payment.rs`, and `inbound/mod.rs`. No Oracle schema migrations are changed.

## Open questions

None for routing `atm`, `cards`, and `inbound` through Core RPC.
