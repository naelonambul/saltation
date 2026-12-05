# Implementation Plan

## Summary

Close four operational and governance defects from the dual Pro audit (`F6`/`B-03`, `F7`, `B-04`/`N-03`, `F8`):
1. **F6 / B-03 — Split-role readiness signing-key agreement challenge & Core DB probe:**
   - Extend Core `/core/v1/healthz` and Service `/readyz` with a non-mutating authenticated nonce challenge using `SALTATION_CORE_PRODUCT_SIGNING_KEY` (never exposing key material) plus a Core Oracle DB usability probe (`SELECT 1 FROM DUAL`), so mismatched nonblank keys or Core-only DB outages fail readiness with `503`.
   - Add listener integration regressions for mismatched nonblank keys, matched keys, and Core DB usability; update `README.md`.
2. **F7 — Align Prometheus RSS alert threshold with 512m split-role container limits:**
   - Lower `SaltationBankMemoryHigh` in `infra/observability/prometheus/alerts.yml` below the `512m` split-role limit (e.g., 384 MiB / 75% of 512 MiB) and add a static test verifying the alert threshold is strictly below configured Compose memory limits for `bank` and `bank-core`.
3. **B-04 / N-03 — Always-on OTN Oracle benchmark disclosure gate & archive-mode file list:**
   - Add `--oracle-disclosure-only`, `--pr-body <path>`, and `--files-from <path>` (Git-less archive support) to `scripts/ops/check_policy_rules.py` (comment-free/docstring-free).
   - Add an unconditional `oracle-disclosure` job in `.github/workflows/repository.yml` (runs on every PR including `docs-only` and `edited`, scanning repo files + PR body, included in `summary.needs`) and update `scripts/tests/test_workflow.py` + `scripts/ops/test_policy_rules.py`.
4. **F8 — Harden Rust architectural boundary scanner:**
   - Replace the regex-only import matcher in `scripts/ops/check_policy_rules.py` with a lexical + recursive `use`-tree parser catching namespace aliases (`use crate::features as f;`), nested groups (`use crate::{features::pension};`), globs, and `super::` relative imports, with negative and positive fixtures in `scripts/ops/test_policy_rules.py`.

## Files and components that change

- `README.md`
- `bank/crates/common/src/core_rpc/**`, `bank/crates/core/src/core_rpc/**`, `bank/crates/service/src/{app.rs,core_rpc.rs}`, `bank/tests/listeners.rs`
- `infra/observability/prometheus/alerts.yml` (+ `alerts.test.yml` if applicable)
- `scripts/ops/{check_policy_rules.py,test_policy_rules.py,test_compose_budget.py,test_retention.py}`
- `scripts/tests/test_workflow.py`, `.github/workflows/repository.yml`, `checks.json`

## Order of work

1. Implement readiness nonce challenge + Core DB probe in `bank-common`, `bank-core`, `bank-service`, and `bank/tests/listeners.rs`, and update `README.md`.
2. Update `infra/observability/prometheus/alerts.yml` threshold below 512m and add budget-alignment test in `scripts/ops/test_compose_budget.py` / `test_retention.py`.
3. Upgrade `scripts/ops/check_policy_rules.py` (`--oracle-disclosure-only`, `--pr-body`, `--files-from`, and Python lexer/`use`-tree Rust boundary parser) and add comprehensive unit tests in `test_policy_rules.py`.
4. Add unconditional `oracle-disclosure` job to `.github/workflows/repository.yml` and assert it in `scripts/tests/test_workflow.py`.
5. Run all unit, workflow, policy, Oracle `listeners`, and `--full` verification gates.

## Expected byproducts and cleanup

None expected.

## Tests and proof

- `python3 -m unittest scripts.ops.test_policy_rules scripts.ops.test_compose_budget scripts.ops.test_retention scripts.tests.test_workflow scripts.tests.test_comments -v`
- `python3 scripts/ops/check_policy_rules.py`
- `CARGO_BUILD_JOBS=1 cargo test --manifest-path bank/Cargo.toml --workspace --lib`
- `scripts/dev/it-oracle.sh listeners`
- `python3 scripts/repo.py status --change split-role-readiness-and-policy-gates`
- `python3 scripts/oracle_pr_route.py --local-change split-role-readiness-and-policy-gates`
- `python3 scripts/repo.py verify --change split-role-readiness-and-policy-gates --full`

## Risks and mitigations

- **Workflow invariant regressions:** Mitigated by keeping `summary.needs` synchronized and running `scripts/tests/test_workflow.py`.
- **Comment/docstring rule in `scripts/**/*.py`:** Enforced by `scripts/tests/test_comments.py` (zero comments/docstrings in Python scripts).

## Rollback or recovery

Revert the branch or merge commit cleanly; no database migration is introduced.

## Open questions

None.
