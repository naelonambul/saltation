# Implementation Plan

## Summary

Roll back the product files introduced by Stage 10 PR #78 (`653c0f5`) so the repository returns cleanly to the Stage 9 (`77810a3`) canonical `saltation.log/1` broker contract (with `bank` emitting verbatim `saltation.log/1` JSON to Apache Iggy and zero Bronze/lakehouse coupling in `bank`), while preserving the historical merged packet `changes/stage10-lakehouse-bronze/` untouched per `changes/README.md`.

After this rollback merges, a clean Stage 10 v2 packet will re-introduce the Lakehouse Bronze stack under the industry-standard boundary (`infra/iggy-connect/` owning the raw-to-Bronze projection patch, `bank/` completely outside `write_scope`), alongside a `spec.md` update splitting `analytics/` into top-level `pipelines/` and `ml/`.

## Files and components that change

Restore all 15 non-packet product paths modified by `653c0f5` to their exact `77810a3` (Stage 9) state:

- **Restored to `77810a3`:**
  - `bank/src/features/outbox_relay/iggy.rs`
  - `bank/tests/outbox.rs`
  - `checks.json`
  - `docs/dev-host.md`
  - `infra/compose/.env.example`
  - `infra/compose/platform.yml`
  - `infra/lab/README.md`
  - `scripts/ops/check_compose_budget.py`
  - `scripts/ops/test_compose_budget.py`
- **Removed (added by `653c0f5`):**
  - `infra/compose/iggy-connect/Dockerfile`
  - `infra/compose/iggy-connect/config.toml`
  - `infra/compose/iggy-connect/sinks/iceberg.toml`
  - `infra/lab/ansible/lakehouse.yml`
  - `scripts/ops/bootstrap_lakehouse.py`
  - `scripts/ops/test_bootstrap_lakehouse.py`
- **Explicitly untouched:** `changes/stage10-lakehouse-bronze/` (historical merged packet preserved with zero diff).

## Order of work (delegated to `gpt-6.2-sol` medium worker, verified by coordinator)

1. **Unit 1 — Restore all 15 Stage 10 product paths to `77810a3`**
   - Apply the path-limited inverse of `653c0f5` without touching `changes/stage10-lakehouse-bronze/`.
   - Proof: `git diff 77810a3 -- bank checks.json docs infra scripts` is empty; `git diff HEAD -- changes/stage10-lakehouse-bronze/` is empty; `python3 -m unittest scripts/ops/test_compose_budget.py scripts/ops/test_event_contracts.py -v` passes; `python3 scripts/repo.py status --change revert-stage10-lakehouse-bronze` reports `status: ok`.
2. **Unit 2 — Verification & Independent Review**
   - Proof: `python3 scripts/tests/run.py` passes locally; `gpt-6.2-astra` (`medium`) or `gpt-6.2-sol` (`medium`) confirms clean Stage 9 restoration; record `changes/revert-stage10-lakehouse-bronze/review.md`; full Python 3.13 + OCI CI passes on the PR head.

## Expected byproducts and cleanup

- `.evidence/<run-id>/`: ignored verification evidence if generated locally; no tracked byproducts.

## Tests and proof

- `git diff 77810a3 -- bank checks.json docs infra scripts` produces zero lines (byte-for-byte restoration of Stage 9 product tree).
- `git diff HEAD -- changes/stage10-lakehouse-bronze/` produces zero lines (historical packet intact).
- `python3 -m unittest scripts/ops/test_compose_budget.py scripts/ops/test_event_contracts.py -v` and `python3 scripts/tests/run.py` pass.
- `python3 scripts/repo.py status --change revert-stage10-lakehouse-bronze` passes (`status: ok`, `readiness=ready`).
- Full PR-head GitHub Actions CI (Python 3.13 + OCI `rust-*`, `python`, `web`, `oracle-integration`, `summary`) passes before merge.

## Risks and mitigations

- **Historical packet accidentally reverted:**
  - *Mitigation:* Verify `git diff HEAD -- changes/stage10-lakehouse-bronze/` is empty before committing.
- **Stage 9 Dual-Sink regression:**
  - *Mitigation:* Exact byte-for-byte restoration to `77810a3` verified by `git diff 77810a3 -- bank ...` plus full PR-head `oracle-integration` CI.

## Rollback or recovery

- Standard `git revert` of the rollback commit if ever needed.

## Open questions

- None.
