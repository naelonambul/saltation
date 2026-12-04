# Implementation Plan

## Summary

Close two high-priority domain/ledger defects identified by the post-Core-split dual Pro audit (`F1` Blocking and `F4` Important):
1. **F1 — Authoritative `DEMAND`-only account subtype enforcement for Core product movements and product services:**
   - Add `RejectionReason::AccountSubtypeNotAllowed` (`ACCOUNT_SUBTYPE_NOT_ALLOWED`) to `bank_common::core_rpc::movements` and both rejection enums in `contracts/schemas/event-payloads.schema.json`.
   - Enforce `account.subtype == "DEMAND"` authoritatively inside `bank-core` `movements::attempt` while accounts are locked, with deterministic cross-leg rejection precedence (`AccountNotFound` → `AccountSubtypeNotAllowed` → `AccountNotActive` → `InsufficientBalance`) and zero partial posting.
   - Align `insurance` and `installment` service-side linked-account resolution with `savings`/`investment`/`pension`: enforce `subtype = 'DEMAND'` and fresh-only `status = 'ACTIVE'` while resolving saved replay/pending operations first and keeping insurance finish-time locking separate from fresh eligibility.
2. **F4 — Guard investment `SELL` settlement against missing/zero holdings and overselling:**
   - Reject `qty <= 0 || self.quantity > qty` before cost-basis arithmetic in `Trade::settle` (`bank/crates/service/src/features/investment/mod.rs`) and use `checked_div` defensively so invalid sells return HTTP `400` without panicking.

(`I-03` pension lifecycle state machine is intentionally deferred to a separate PR per owner decision.)

## Files and components that change

- `spec.md` (root baseline updated to match `changes/ledger-subtype-and-investment-guards/spec.md`)
- `bank/crates/common/src/core_rpc/movements.rs`
- `bank/crates/core/src/core_rpc/movements.rs`
- `bank/crates/service/src/features/insurance/mod.rs`, `bank/crates/service/src/features/insurance/sql/account.sql` (plus separate lock query if needed)
- `bank/crates/service/src/features/installment/mod.rs`, `bank/crates/service/src/features/installment/sql/account.sql`
- `bank/crates/service/src/features/investment/mod.rs`
- `contracts/schemas/event-payloads.schema.json`
- `scripts/ops/test_event_contracts.py`
- `bank/tests/listeners.rs`, `bank/tests/mydata_tier1.rs`, `bank/tests/mydata_tier2.rs`

## Order of work

1. Add `AccountSubtypeNotAllowed` to `bank-common`, `contracts/schemas/event-payloads.schema.json`, and `scripts/ops/test_event_contracts.py`.
2. Enforce `account.subtype == "DEMAND"` with deterministic precedence in `bank-core` `movements::attempt` and add unit tests.
3. Update `insurance` and `installment` service-side linked-account eligibility & retry ordering without breaking recovery or finish-time locking.
4. Guard `Trade::settle` in `investment/mod.rs` against `qty <= 0 || self.quantity > qty` and add unit tests.
5. Add Oracle integration regression tests in `listeners.rs`, `mydata_tier1.rs`, and `mydata_tier2.rs`.
6. Sync root `spec.md` with the approved F-51 invariant and run full verification.

## Expected byproducts and cleanup

- Ephemeral Colima/Docker Oracle test containers created during `scripts/dev/it-oracle.sh` and `scripts/repo.py verify --full`: torn down cleanly via `it-oracle.sh down` and `colima stop` before reporting done.
- Scratch Codex prompt/brief files under the agent conversation scratch directory (outside the repository): not tracked in git.

## Tests and proof

- `scripts/dev/ci-rust.sh test` (includes `fmt`, `clippy --all-targets`, service dependency-tree check, and workspace unit tests)
- `python3 scripts/ops/test_event_contracts.py`
- `scripts/dev/it-oracle.sh listeners`
- `scripts/dev/it-oracle.sh mydata-tier1`
- `scripts/dev/it-oracle.sh mydata-tier2`
- `python3 scripts/ops/check_policy_rules.py`
- `python3 scripts/repo.py status --change ledger-subtype-and-investment-guards`
- `python3 scripts/oracle_pr_route.py --local-change ledger-subtype-and-investment-guards`
- `python3 scripts/repo.py verify --change ledger-subtype-and-investment-guards --full`

## Risks and mitigations

- **Retry regression if `ACTIVE` check blocks in-flight recovery:** Mitigated by resolving saved replay/pending operations before fresh eligibility and keeping finish-time locking separate from fresh enrollment eligibility, verified with deactivated-account replay/recovery tests.
- **Schema/event drift:** Mitigated by updating both rejection enums in `contracts/schemas/event-payloads.schema.json` and validating via `scripts/ops/test_event_contracts.py`.

## Rollback or recovery

Revert the branch or merge commit cleanly; no database migration or destructive schema change is introduced.

## Open questions

None. (`I-03` pension lifecycle state machine is explicitly split into a separate PR by owner decision.)
