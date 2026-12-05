# Implementation Plan

## Summary

Close the final three Important findings from the dual Pro audit (`I-03`, `I-05`, `F3`/`I-08`), following explicit owner decisions (`I-03 = 1-A`, `I-08 = 2-A`):
1. **I-03 (`1-A`) — Consistent Pension lifecycle (`ACTIVE` / `PAYOUT` / `CLOSED`):**
   - Enforce in `bank/crates/service/src/features/pension/` (`mod.rs` + `sql/update_account.sql`):
     - Zero-funded or funded opening starts `ACTIVE`.
     - Partial `PAYOUT` transitions `ACTIVE` → `PAYOUT`.
     - `PAYOUT` permits further `PAYOUT` and `WITHDRAWAL`, and rejects new `CONTRIBUTION`.
     - Full drain (`amount == balance`) via either `WITHDRAWAL` or `PAYOUT` transitions permanently to `CLOSED`, where all new monetary mutations are rejected (reads and matching completed replays remain allowed).
   - Align `contracts/openapi/pension.yaml` and `spec.md` (`F-50`, including the `999,999,999,999` per-withdrawal cap).
2. **F3 / I-08 (`2-A`) — Pending product-operation observability, alerts, and safe operator inspect/reconcile:**
   - Expose Prometheus gauges for pending product-operation count and max pending age per product domain (no PII/customer/key labels) and add a 5-minute pending-age warning alert in `infra/observability/prometheus/alerts.yml`.
   - Add protected internal operator endpoints (`X-Internal-Token` on `/internal/v1/...`) to inspect pending product operations (redacted reference, domain, age, `decided_at`) and safely reconcile a specific pending operation by reloading its persisted intent and looking up Core movement outcome (never deleting reservations by age alone and never accepting replacement amounts/accounts).
   - Document MyData `READ ONLY` eventual-consistency semantics across split-role product writes in `spec.md` (`F-45`) and `README.md`.
3. **I-05 — Real fault-injecting split-role crash-recovery tests:**
   - Add test-only RPC fault-injection proxy tests in `bank/tests/mydata_tier1.rs` and `bank/tests/mydata_tier2.rs` exercising real public HTTP → Service → Core calls where Core commits and the response is dropped before reaching Service, followed by Service restart/re-creation and recovery (both client retry and operator reconciliation), asserting exact single financial effect, exact product state, lock release, and MyData visibility before/after reconciliation.

## Files and components that change

- `spec.md`, `README.md`, `contracts/openapi/pension.yaml`, `contracts/openapi/internal.yaml`
- `bank/crates/service/src/features/pension/**`
- `bank/crates/service/src/features/internal/**` (and read/reconcile hooks in `installment`, `insurance`, `savings`, `investment`, `shared`, `app.rs`)
- `infra/observability/prometheus/alerts.yml`, `scripts/ops/test_retention.py`
- `bank/tests/mydata_tier1.rs`, `bank/tests/mydata_tier2.rs`

## Order of work

1. Implement pension lifecycle transitions (`1-A`) in `pension/mod.rs` and `pension/sql/update_account.sql` and update `contracts/openapi/pension.yaml`.
2. Add pending-operation Prometheus metrics, 5m alert in `alerts.yml` (+ `test_retention.py` assertion), and protected `/internal/v1/` inspect + reconcile endpoints (`2-A`).
3. Add comprehensive pension lifecycle tests, operator inspect/reconcile tests, and real response-drop / Service-restart fault-injection tests in `mydata_tier1.rs` and `mydata_tier2.rs`.
4. Update `README.md` and run unit, retention, policy, Oracle `mydata-tier1` + `mydata-tier2`, and `--full` verification.

## Expected byproducts and cleanup

None expected.

## Tests and proof

- `CARGO_BUILD_JOBS=1 cargo fmt --manifest-path bank/Cargo.toml --all --check`
- `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path bank/Cargo.toml --workspace --tests --locked --offline -- -D warnings`
- `python3 -m unittest scripts.ops.test_retention -v`
- `scripts/dev/it-oracle.sh mydata-tier1`
- `scripts/dev/it-oracle.sh mydata-tier2`
- `python3 scripts/ops/check_policy_rules.py`
- `python3 scripts/repo.py status --change pension-lifecycle-and-pending-recovery`
- `python3 scripts/oracle_pr_route.py --local-change pension-lifecycle-and-pending-recovery`
- `python3 scripts/repo.py verify --change pension-lifecycle-and-pending-recovery --full`

## Risks and mitigations

- **Cross-feature imports violating `check_policy_rules.py`:** Keep shared pending-operation reconciliation helpers in `bank/crates/service/src/shared/` or dispatch from `app` / `internal` strictly respecting one-way `app -> features -> shared` boundaries.
- **Unsafe deletion of pending rows:** Operator reconciliation ONLY replays/finalizes persisted intent against Core lookup; never deletes pending rows by age alone.

## Rollback or recovery

Revert the branch or merge commit cleanly; no database migration is introduced.

## Open questions

None (owner explicitly selected `I-03 = 1-A` and `I-08 = 2-A`).
