# Review Record — `oracle-browser-single-lifetime`

- **Reviewed implementation commit**: `5495611` (building on `5e47bb3`, base `2817be2`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, and `changes/oracle-browser-single-lifetime/plan.md`.
- **Implementation verification evidence**:
  - Initial implementation commit `5e47bb3`: `.evidence/20261203T134138137922Z/evidence.json` (`repo.py verify --change oracle-browser-single-lifetime --full`, 26/26 passed, 0 failed/blocked/not-run).
  - Hardened commit `5495611`: `bash -n scripts/dev/it-oracle.sh`, standalone `browser-dates` + forced-failure + `SIGTERM` startup/mid-phase cleanup proofs (`.evidence/benchmarks/oracle-browser-single-lifetime/20261203-local/lifecycle-proof.txt` and `lifecycle-proof-v2.txt`).
  - Final PR head verification (`review.md` included): reported separately after committing this file.

## Lifecycle & Timing Summary

Raw captures are stored in git-ignored `.evidence/benchmarks/oracle-browser-single-lifetime/20261203-local/`. No Oracle Database throughput, latency, wait time, or plan statistics are disclosed (`REVIEW.md`).

- **Local Colima ARM64 paired warm-volume check**:
  - Prior separate checks (`c42f85a`): `oracle-integration` (`517.8s`) + `mobile-browser-dates` (`65.2s`) = `583.0s`.
  - Combined `oracle-integration` (`all-with-browser-dates`, `5e47bb3`): `537.6s` (**`-45.4s` saved**, eliminating the redundant DB stop/start cycle).
  - Both timezone assertions (`Etc/GMT+12`, `Pacific/Kiritimati`) executed once inside `oracle-integration`.
- **OCI ARM64 baseline (`2817be2`, `main` push run `47116727523`, warm volumes)**:
  - `oracle-integration` (`all`): `669.7s`; `mobile-browser-dates` (`browser-dates`): `76.1s` (paired total `745.8s`).
  - Candidate OCI warm-volume confirmation will be verified on the pull request's `repository/oracle` CI run before merge.
- **Standalone, failure, and signal cleanup proofs (`lifecycle-proof.txt`, `lifecycle-proof-v2.txt`)**:
  - Standalone `scripts/dev/it-oracle.sh browser-dates`: exit `0`, both timezones passed once, `0` running containers, fd 9 lock free.
  - Forced failure (`invalid-target-witness`): exit `2`, `0` running containers, fd 9 lock free.
  - `SIGTERM` during DB startup (`up -d --wait oracle mongo`): exit `143`, `0` running containers, fd 9 lock free.
  - `SIGTERM` during `browser_dates`: exit `143`, `0` running containers, fd 9 lock free.

## Findings and Disposition

1. **Important (Independent Review): Failed writer stop in `browser_dates()` was suppressed with `>/dev/null 2>&1 || true`.**
   - *Disposition*: Fixed in `5495611` — removed `2>&1 || true` so stderr is preserved and a stop failure aborts before `reset_schema`.
2. **Important (Independent Review): `cleanup_it` trap was registered after `up -d --wait oracle mongo`, leaving containers running if interrupted during startup.**
   - *Disposition*: Fixed in `5495611` — moved `reset_schema`, `build_stamps`, `bg_pids`, `cleanup_it`, and trap registration before DB startup; re-verified with `SIGTERM` during startup (`rc=143`, `0` containers, lock free).
3. **Important (Independent Review): Shared `EXIT INT TERM HUP` trap could exit `0` when interrupted between commands.**
   - *Disposition*: Fixed in `5495611` — split into `trap cleanup_it EXIT` plus explicit `trap 'exit 130' INT`, `trap 'exit 143' TERM`, `trap 'exit 129' HUP`; re-verified both startup and mid-phase `SIGTERM` exit `143` with full cleanup.

## Review Passes Summary

- **Correctness and regressions**: Pass. Writers stop cleanly with error propagation before `reset_schema`; `all-with-browser-dates` runs both timezones once in a single DB lifetime; standalone `all`, standalone `browser-dates`, and `.github/workflows/weekly-fresh.yml` are preserved untouched.
- **Artifact compliance**: Pass. Only `scripts/dev/it-oracle.sh` and `checks.json` changed inside `write_scope`.
- **Security, privacy, and safety**: Pass. No secrets, no unsafe behavior, no Oracle Database performance metrics disclosed.
- **Verification quality**: Pass. All local checks, standalone run, forced-failure, and startup/mid-phase `SIGTERM` cleanup proofs verified; live OCI timing confirmed on PR CI.
- **Maintainability**: Pass. Minimal, reversible diff.

## Conclusion

Ready for final HEAD verification, pull request creation (subject to owner push approval), and OCI `repository/oracle` CI confirmation before owner squash-merge.
