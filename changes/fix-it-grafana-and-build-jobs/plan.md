# Plan: fix-it-grafana-and-build-jobs

## Goal

Eliminate two recurring local/CI integration test flakes:
1. Grafana SQLite `database is locked` startup crashes on fresh volumes under the `0.10` CPU ceiling.
2. `ld` OOM (`signal 9`) during `scripts/dev/it-oracle.sh` multi-binary linking when `CARGO_BUILD_JOBS` is not explicitly exported.

## Execution Route

- **Route**: Single agent (trivial 2-file change, ~4 lines total).

## Files and Components

- `infra/compose/compose.yml`: Add `GF_DATABASE_HIGH_AVAILABILITY: "false"`, `GF_DATABASE_QUERY_RETRIES: "10"`, `GF_DATABASE_TRANSACTION_RETRIES: "20"`, and `GF_ANALYTICS_CHECK_FOR_UPDATES: "false"` under `services.grafana.environment` so single-instance Grafana disables HA DB locking (`infra.lockservice`), retries transient SQLite lock contention under the `0.10` CPU ceiling without deadlocking migrations, and skips external update checks during startup.
- `scripts/dev/it-oracle.sh`: Always pass `-e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}"` to `cargo_container` so default linking stays single-job (matching `scripts/dev/ci-loadtest.sh`) while still honoring an explicit caller override.

## Order of Work

1. Edit `infra/compose/compose.yml` (`grafana.environment`) and `scripts/dev/it-oracle.sh` (line 306).
   - Proof: `bash -n scripts/dev/it-oracle.sh && docker compose -f infra/compose/compose.yml --env-file infra/compose/.env.example --profile local config >/dev/null && python3 scripts/ops/check_compose_budget.py static`.
2. Commit locally, run `python3 scripts/oracle_pr_route.py --local-change fix-it-grafana-and-build-jobs` and `python3 scripts/repo.py verify --change fix-it-grafana-and-build-jobs --full`, and record review/evidence.

## Risks and Mitigations

- **Risk**: `GF_DATABASE_HIGH_AVAILABILITY: "false"` assumes a single Grafana replica.
  - **Mitigation**: Saltation always runs a single Grafana instance backed by local SQLite; disabling HA DB locking and raising SQLite retry counts (`query_retries=10`, `transaction_retries=20`) avoids both `SQLITE_BUSY` crashes and the migration deadlock caused by `max_open_conn=1`.
- **Risk**: `CARGO_BUILD_JOBS=1` increases cold compile time slightly.
  - **Mitigation**: Prevents `ld` OOM kills on constrained Docker VMs and remains overridable via `CARGO_BUILD_JOBS=<n>`.

## Rollback

Revert the single squash commit on `main`.

## Expected Byproducts and Cleanup

- **Worktree**: `/Users/ckh/repos/saltation-fix-it-grafana-and-build-jobs` — task-owned; retain through PR merge and remove afterward.
- **Verification evidence**: `.evidence/<run>/evidence.json` — ignored by Git; retain until PR merge.
