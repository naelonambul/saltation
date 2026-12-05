# Implementation Plan

## Summary

Route the self-hosted `oracle` job in `.github/workflows/repository.yml` and the `oracle-fresh` job in `.github/workflows/weekly-fresh.yml` from the slow OCI Linux ARM64 runner to the local Apple Silicon Mac mini macOS ARM64 runner (`saltation-mac-mini`, labels `self-hosted`, `macOS`, `ARM64`, `saltation-oracle`) using Colima (`DOCKER_CONTEXT=colima`), `CARGO_BUILD_JOBS=1`, and GNU `coreutils` `timeout`.

## Files and components that change

- `.github/workflows/repository.yml`
- `.github/workflows/weekly-fresh.yml`
- `scripts/tests/test_workflow.py`

## Order of work

1. Update `jobs.oracle` in `.github/workflows/repository.yml` (`runs-on`, `DOCKER_CONTEXT`, `CARGO_BUILD_JOBS`, and macOS GNU `coreutils` PATH step).
2. Update `jobs.oracle-fresh` in `.github/workflows/weekly-fresh.yml` identically.
3. Update `scripts/tests/test_workflow.py` to expect `"macOS"` in the non-`docs-only` Oracle runner selector.
4. Run control-plane tests, policy checks, and `repo.py status` / `oracle_pr_route.py`.

## Expected byproducts and cleanup

None expected.

## Tests and proof

- `python3 scripts/tests/run.py`
- `python3 scripts/ops/check_policy_rules.py`
- `python3 scripts/repo.py status --change macos-oracle-ci-runner`
- `python3 scripts/oracle_pr_route.py --local-change macos-oracle-ci-runner`
- Live PR CI run executing `repository/oracle` on `saltation-mac-mini`.

## Risks and mitigations

- **macOS `timeout` incompatibility (`cargo-container.sh` uses `timeout --kill-after=5s`):** Mitigated by verifying and exposing `/opt/homebrew/opt/coreutils/libexec/gnubin` on `GITHUB_PATH`.
- **Docker context drift:** Mitigated by pinning `DOCKER_CONTEXT: colima` in job `env` alongside the runner's `hook-job-started.sh` readiness check.

## Rollback or recovery

Revert this commit to route `oracle` and `oracle-fresh` back to `["self-hosted","linux","ARM64","saltation-oracle"]`.

## Open questions

None.
