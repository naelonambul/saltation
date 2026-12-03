# Implementation Plan

## Summary

Eliminate the redundant Oracle and MongoDB stop/start cycle between `oracle-integration` (`it-oracle.sh all`) and `mobile-browser-dates` (`it-oracle.sh browser-dates`) by running `browser-dates` inside the same database container lifetime via a dedicated `all-with-browser-dates` target in `scripts/dev/it-oracle.sh` and updating `checks.json`.

Standalone `scripts/dev/it-oracle.sh all` and `scripts/dev/it-oracle.sh browser-dates` remain intact so local developer usage and `.github/workflows/weekly-fresh.yml` continue to run each suite exactly once without modifying any workflow file.

## Baseline, metrics, and acceptance criteria

- **Baseline revision**: `2817be294822f063576c3d134bfcc1217ea9b492` (`main`), OCI ARM64 (`ssh oracle`, 4 vCPU Ampere, 24 GiB RAM) with warm `saltation-it` volumes and warm `lld + line-tables-only` Cargo cache.
- **Measurement protocol**:
  - Compare matched warm-volume runs of baseline (`it-oracle.sh all` followed by standalone `it-oracle.sh browser-dates`) against candidate (`it-oracle.sh all-with-browser-dates`).
  - Record monotonic timestamps for writer stop, DB teardown, startup-to-ready, fixture reset, browser timezone assertions (`Etc/GMT+12`, `Pacific/Kiritimati`), and final cleanup.
  - Store all raw captures in git-ignored `.evidence/benchmarks/oracle-browser-single-lifetime/<run-id>/`. Do not disclose Oracle Database throughput, latency, wait time, or plan statistics in tracked files, `review.md`, or PR text (`REVIEW.md`).
- **Numeric Go / No-Go criteria**:
  - Combined `all-with-browser-dates` saves at least `20 s` end-to-end wall time compared to the paired `all` + standalone `browser-dates` total on matched warm volumes.
  - Writers (`bank`, `bank-core`, `web`, `alloy`, `loki`, `prometheus`, `grafana`) stop before `reset_schema` in `browser_dates()`.
  - Both timezone assertions (`Etc/GMT+12`, `Pacific/Kiritimati`) execute exactly once in `all-with-browser-dates`, and named failure evidence (`browser-dates: browser zone ...`, `browser-dates: failed zones:...`) is preserved.
  - Standalone `scripts/dev/it-oracle.sh browser-dates`, `oracle_pr_route.py` path routing, and `.github/workflows/weekly-fresh.yml` coverage remain intact.
  - Lock release (fd 9) and service cleanup (`cleanup_it`) succeed cleanly on success, forced failure, and interruption (`SIGINT`/`SIGTERM`).

## Files and components that change

- `scripts/dev/it-oracle.sh`:
  - Stop active writer/app services (`bank`, `bank-core`, `web`, `alloy`, `loki`, `prometheus`, `grafana`) at the start of `browser_dates()` before calling `reset_schema`.
  - Support `all-with-browser-dates` target that runs the `all` sequence followed by `time_oracle_phase browser-dates run_target browser-dates` inside the same Oracle/MongoDB container lifetime, while keeping `all` and `browser-dates` standalone targets unchanged.
- `checks.json`:
  - Change `oracle-integration` `argv` from `["scripts/dev/it-oracle.sh", "all"]` to `["scripts/dev/it-oracle.sh", "all-with-browser-dates"]`.
  - Remove the redundant `mobile-browser-dates` entry (all of its `paths` are already subsets of `oracle-integration`'s `paths`).

## Order of work

1. **Update `scripts/dev/it-oracle.sh` and `checks.json`**
   - Files: `scripts/dev/it-oracle.sh`, `checks.json`.
   - Action: Stop writers before `reset_schema` in `browser_dates()`, add `all-with-browser-dates` sharing the single DB lifetime, update `checks.json` `oracle-integration` to invoke `all-with-browser-dates`, and remove the duplicate `mobile-browser-dates` entry.
   - Proof: `bash -n scripts/dev/it-oracle.sh && python3 scripts/tests/run.py` passes (including `test_workflow.py` and `checks.json` schema validation).

2. **Verify standalone `browser-dates`, failure/interrupt cleanup, and full local suite**
   - Files: none (local verification + raw captures under `.evidence/benchmarks/oracle-browser-single-lifetime/`).
   - Action: Run standalone `scripts/dev/it-oracle.sh browser-dates` (verifying both timezones execute once and cleanup stops all containers and releases fd 9), verify forced-failure and interrupt (`SIGINT`) cleanup leaves zero running project containers and releases the lock, and run `python3 scripts/oracle_pr_route.py --local-change oracle-browser-single-lifetime` + `python3 scripts/repo.py verify --change oracle-browser-single-lifetime --full`.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`, `blocked`, or `not-run` checks and clean lock/container state.

3. **Matched warm-volume timing comparison on OCI ARM64 & review record**
   - Files: `changes/oracle-browser-single-lifetime/review.md` (after verification).
   - Action: Capture matched warm-volume wall-time breakdown on OCI ARM64 (saved in ignored `.evidence/benchmarks/oracle-browser-single-lifetime/<run-id>/`), run independent read-only review against `REVIEW.md`, author `review.md`, commit, and re-run completion verification on the final HEAD.
   - Proof: `python3 scripts/repo.py status --change oracle-browser-single-lifetime` clean and final HEAD `verify --full` green.

## Expected byproducts and cleanup

- **`.evidence/benchmarks/oracle-browser-single-lifetime/<run-id>/`**: Raw wall-time and lifecycle phase logs. Owned by this change, git-ignored; **retain** as local evidence.
- **Temporary `saltation-it` Compose containers**: Stopped automatically by `cleanup_it` on exit (warm volumes `saltation-it_oradata` and `saltation-it_mongodata` preserved).

## Tests and proof

- `bash -n scripts/dev/it-oracle.sh`
- `python3 scripts/tests/run.py`
- `scripts/dev/it-oracle.sh browser-dates` (standalone execution + cleanup verification)
- Forced-failure and `SIGINT` interrupt cleanup check (lock release + zero running `saltation-it` containers)
- `python3 scripts/oracle_pr_route.py --local-change oracle-browser-single-lifetime`
- `python3 scripts/repo.py verify --change oracle-browser-single-lifetime --full`
- `python3 scripts/repo.py status --change oracle-browser-single-lifetime`

## Risks and mitigations

- **Risk: `generator-lifecycle` leaves `bank`/`bank-core` writing to Oracle/Mongo when `browser_dates()` calls `reset_schema`.**
  - *Mitigation*: Explicitly stop `bank bank-core web alloy loki prometheus grafana` before `reset_schema` inside `browser_dates()`.
- **Risk: Duplicate `browser-dates` execution in `.github/workflows/weekly-fresh.yml`.**
  - *Mitigation*: Keep `all` unchanged for `weekly-fresh.yml` and introduce `all-with-browser-dates` for `checks.json`.
- **Risk: Path routing regression after removing `mobile-browser-dates` from `checks.json`.**
  - *Mitigation*: Confirmed every path in `mobile-browser-dates` (`web/**`, `contracts/**`, `bank/**`, `infra/**`, `scripts/dev/**`) is already matched by `oracle-integration`; verified via `scripts/tests/run.py` and `oracle_pr_route.py`.

## Rollback or recovery

- Revert the squash commit to restore `checks.json` (`oracle-integration` -> `all` + separate `mobile-browser-dates`) and `scripts/dev/it-oracle.sh`. No persistent volume or schema migration is involved.

## Open questions

None.
