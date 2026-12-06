# Implementation Plan

## Summary
MLOps-focused simplification of `generator/` and `loadtest/` (`Option B`, net **-7,718 lines** across 57 files):
1. **`generator/` (-4,089 net lines)**: retire the historical Python-generator migration comparison harness, Stage 6 crash-takeover/lease/wave recovery state machine, and AST import-boundary test while preserving customer/account seeding, normal traffic, Fraud A–G and MyData scenarios, backfill/live modes, deterministic seeds, and ground-truth label integrity.
2. **`loadtest/` (-3,637 net lines)**: retire the `loadtest/src/host/` Docker/cgroup/events/binding/resources/audit provenance subtree and host-dependent flags/verdicts while preserving the repeatable transfer workload driver and the Oracle N-5 ledger reconciliation oracle.

## Files and components that change
- **`generator/`** (40 files changed, +641 / -4,730):
  - Deleted: `generator/tests/candidate_harness/{oci_evidence.py,proof.py,proxy.py,truth.js}`, `generator/tests/candidate-*.sh`, `generator/tests/compare-scenarios.py`, `generator/tests/oci-candidate.sh`, `generator/tests/fixtures/python_reference.json`, `generator/tests/boundaries/architecture.rs`.
  - Simplified: `generator/src/shared/truth/{stage6.rs,recovery.rs}` and callers/tests (`fixture_recovery.rs`, `mydata_driver.rs`, `stage6_recovery.rs`, etc.) to a clean single-writer fresh-run model with explicit backfill-to-live handoff and durable completion/label integrity.
- **`loadtest/`** (13 files changed, +26 / -3,663):
  - Deleted: `loadtest/src/host/{audit.rs,binding.rs,cgroup.rs,docker.rs,engine.rs,events.rs,mod.rs,resource.rs,tests.rs}`.
  - Simplified: `loadtest/src/{main.rs,evidence/*}` and `loadtest/tests/cli_contract.rs`; Oracle N-5 reconciliation (`loadtest/src/oracle/*`) and workload driver (`loadtest/src/workload/*`) preserved intact.
- **`scripts/`**: remove stale references to retired candidate harnesses and removed `loadtest` host-audit flags.

## Order of work
1. Remove historical Python-comparison harnesses, AST architecture test, and Stage 6 takeover/lease recovery in `generator/` while preserving label integrity and deterministic schedules.
2. Remove `loadtest/src/host/` and host-provenance flags/verdicts while keeping workload execution and Oracle N-5 ledger reconciliation intact.
3. Update affected script/CI references and verify fmt, clippy, offline unit tests, policy, comment-ratchet, and lint checks.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Local feature branch `refactor/mlops-slim-generator-loadtest` | repo owner | Until PR merge | Delete after squash merge to `main` | Low (merged in Git history) |

## Tests and proof
- `generator/`: `cargo fmt --check`, `cargo clippy --offline --locked --all-targets -- -D warnings`, `cargo test --offline --locked` (**38 passed, 0 failed**)
- `loadtest/`: `cargo fmt --check`, `cargo clippy --offline --locked --all-targets -- -D warnings`, `cargo test --offline --locked` (**33 passed, 0 failed**, full Oracle N-5 reconciliation suite intact)
- `check_policy_rules.py`, `check_new_comments.py`, `repo.py lint`, `git diff --check` (ALL PASS)
- Full GitHub CI (`rust`, `oracle`, `python`, `web`, `control-plane-tests`) on PR

## Risks and mitigations
- **Risk**: Interrupted Stage 6 generation runs can no longer be resumed mid-wave.
  - **Mitigation**: Interrupted runs remain explicitly marked incomplete and are rejected for reuse; operators discard and rerun with a fresh run ID so training labels stay clean.
- **Risk**: Removing Docker/cgroup host audit drops deployment-bound capacity qualification from `loadtest`.
  - **Mitigation**: Explicit owner-approved MLOps scope simplification; Oracle N-5 ledger reconciliation and workload pressure remain intact.

## Rollback or recovery
Single squash-merged PR on `main` @ `20ddbd3`; revertible cleanly via `git revert`.

## Open questions
None.
