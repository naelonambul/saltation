# Implementation Plan

## Summary

Close two coupled Core-RPC / outcome-truth defects identified by the post-Core-split dual Pro audit (`B-02` Blocking and `F2` Important), following explicit owner decisions (`1-2` + `2-1`):
1. **B-02 — Bounded tri-state Core completion reconciliation (`Committed` / `NotCommitted` / `Unknown`):**
   - Replace unbounded `in_flight` polling and unsafe error-as-committed inference (`!matches!(..., Ok(false))`) in `bank/crates/service/src/core_rpc.rs` with explicit `CompletionState::{Committed, NotCommitted, Unknown}`, a single monotonic 20s aggregate deadline (15s cap on original call), bounded exponential backoff with jitter, and cancellation propagation.
   - Exclude `PRODUCT_MOVEMENT` from Core's row-based completion probe (`bank/crates/core/src/core_rpc/`) and treat missing/evicted tracker entries conservatively as `Unknown`.
   - On `Unknown`: Service never suppresses `request.completed`; it records its actual error completion with optional `"core_completion": "unknown"` in `contracts/schemas/event-payloads.schema.json`, increments `bank_core_completion_unknown_total{reason}`, and logs a structured warning with `request_id`.
2. **F2 — Public product `request.completed` ownership in Service middleware:**
   - Remove premature `request.completed` (hardcoded HTTP 200) insertion from `bank/crates/core/src/core_rpc/movements.rs`, retaining atomic `product.movement` + ledger posting.
   - Ensure movement RPCs never claim or suppress public Service `request.completed`, so Service outcome middleware records the single canonical public `request.completed` with actual final HTTP status (e.g., `409` on rejected insurance movement), response codes, endpoint, and full handler duration.
   - Extend `bank/tests/outcomes.rs` to cover product/MyData routes and update `spec.md` (`F-35`) and `README.md`.

## Files and components that change

- `spec.md`, `README.md`
- `bank/crates/common/src/core_rpc/**`
- `bank/crates/core/src/core_rpc/**`
- `bank/crates/service/src/core_rpc.rs`, `bank/crates/service/src/shared/outcome/**`, `bank/crates/service/src/shared/product_movement.rs`
- `contracts/schemas/event-payloads.schema.json`, `scripts/ops/test_event_contracts.py`
- `bank/tests/listeners.rs`, `bank/tests/outcomes.rs`, `bank/tests/mydata_tier1.rs`, `bank/tests/mydata_tier2.rs`

## Order of work

1. Add `CompletionState` and optional `"core_completion": "unknown"` schema + `test_event_contracts.py` fixtures.
2. Remove `request.completed` from Core `movements.rs`, exclude `PRODUCT_MOVEMENT` from Core completion probe SQL, and distinguish proven terminal tracker states from unknown/missing entries.
3. Implement bounded 20s tri-state reconciliation in `service/src/core_rpc.rs` and `Unknown` handling/metrics/logging in `service/src/shared/outcome/mod.rs`.
4. Replace unsafe `core_rpc.rs` unit test with comprehensive deterministic tri-state/deadline/backoff/cancellation unit tests, and extend `bank/tests/outcomes.rs` and `listeners.rs` for product routes.
5. Update `README.md` and run unit, event-contract, policy, Oracle integration, and `--full` verification.

## Expected byproducts and cleanup

- Ephemeral Colima/Oracle test containers during local verification: torn down/stopped cleanly when done.

## Tests and proof

- `CARGO_BUILD_JOBS=1 cargo test --manifest-path bank/Cargo.toml --workspace --lib`
- `python3 -m unittest scripts.ops.test_event_contracts -v`
- `scripts/dev/it-oracle.sh listeners`
- `scripts/dev/it-oracle.sh outcomes`
- `scripts/dev/it-oracle.sh mydata-tier1`
- `scripts/dev/it-oracle.sh mydata-tier2`
- `python3 scripts/ops/check_policy_rules.py`
- `python3 scripts/repo.py status --change core-rpc-reconciliation-and-product-outcomes`
- `python3 scripts/oracle_pr_route.py --local-change core-rpc-reconciliation-and-product-outcomes`
- `python3 scripts/repo.py verify --change core-rpc-reconciliation-and-product-outcomes --full`

## Risks and mitigations

- **Duplicate completion on late Core commit after 20s `Unknown`:** Explicitly documented in `spec.md` (`F-35`) and `README.md` per owner decision (`2-1`), observable via `"core_completion": "unknown"` and `bank_core_completion_unknown_total{reason}` rather than silently dropping completion events or hanging indefinitely.
- **Unintended impact on Core-owned routes (`transfers`, `deposits`, `loans`, `atm`, `cards`, `inbound`, `payees`):** Mitigated by preserving positive `completion_committed` suppression for Core-owned routes and validating all routes via `bank/tests/outcomes.rs`.

## Rollback or recovery

Revert the branch or merge commit cleanly; no database migration is introduced.

## Open questions

None (owner explicitly approved `1-2` middleware product completion and `2-1` tri-state `Unknown` without DB migration).
