# Review: product-operation-recovery

- **Reviewed commit**: `43843e8` (base `7aefc35`, branch `change/product-operation-recovery`)
- **Reviewer**: Independent read-only Astra Low (`gpt-6.2-astra --effort low`), 2 passes against `REVIEW.md` and approved `plan.md`
- **Verification evidence**: `.evidence/20261203T054640963409Z/evidence.json` (27/27 passed on `43843e8`, including `oracle-integration` 942.2s with `pension_rollover_recovery_split_core` in `mydata_tier2`)
- **Verdict**: **APPROVE** (Pass 2, 0 blocking findings remaining)

## Findings & Disposition

### Pass 1 (`a0a3591`) — Resolved in `43843e8`
1. **BLOCKING — Ambiguous split-Core connection reset / interrupted response stream bypassed scoped lookup** (`bank/src/core_rpc/mod.rs`, `bank/src/shared/product_movement.rs`)
   - *Disposition*: **Fixed in `43843e8`**. `CoreClient::post_movement_typed` now reads response body bytes before JSON decoding, mapping interrupted reads and transport errors to `CoreMovementRpcError::Transport` (keeping malformed JSON as `Config`) and routing `Transport` through `coordinate`'s scoped lookup recovery (preserving reservation with `DbError::Busy` on miss). Covered by `interrupted_response_body_is_transport` and `ambiguous_dispatch_checks_lookup`.
2. **BLOCKING — Combined-mode `DbError::Busy` bypassed scoped lookup** (`bank/src/shared/product_movement.rs`)
   - *Disposition*: **Fixed in `43843e8`**. Normalized local `Err(MovementError::Db(DbError::Busy))` into `Ok(Err(CoreMovementRpcError::Busy))` so `coordinate` runs the scoped lookup recovery on hit and returns `DbError::Busy` on miss.
3. **BLOCKING — Pre-dispatch (`"unposted"`) rollover test inserted reservation after rollover** (`bank/tests/mydata_tier2.rs`)
   - *Disposition*: **Fixed in `43843e8`**. Both `"posted"` and `"unposted"` pending reservations are now created before advancing Core's business date across midnight, and both are retried through a freshly constructed Service `AppState` (`Clock::init_readonly`).
4. **NON-BLOCKING (for pension) — `matches_command` compares fewer fields than Core's command hash (`print_content`)**
   - *Disposition*: **Noted for Phase 4 (`product-operation-adoption`)**. Pension always supplies `print_content: None`. Before adopting `execute_or_recover` for any domain that varies `print_content`, compare the persisted command hash or expose `print_content` via lookup.

### Pass 2 (`43843e8`)
- All 3 Pass 1 blockers verified resolved with zero new regressions.
- Invariants verified: fixed institution `998`, integer-only KRW/quantities, `#![forbid(unsafe_code)]`, zero new comments (`comment-ratchet` passed), narrow `write_scope`, no secrets or generated artifacts.
