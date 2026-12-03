# Implementation Plan

## Summary

Set `CARGO_BUILD_JOBS: "4"` on the GitHub-hosted `jobs.rust` job in `.github/workflows/repository.yml` so cold Rust CI builds on `ubuntu-latest` (4 vCPU, 16 GiB RAM, no Oracle/Mongo workload) use all 4 vCPUs instead of compiling ~350 crates single-threaded (`J1`), while preserving the `CARGO_BUILD_JOBS=1` default across all local wrappers (`scripts/dev/ci-rust.sh`, `scripts/dev/ci-generator.sh`, `scripts/dev/it-oracle.sh`) and OCI ARM64 Docker builds (`bank/Dockerfile`).

## Baseline, metrics, and acceptance criteria

- **Baseline revision**: `2c45065441e637e25a6f2eb24733767d07854c04` (`main`, post-PR #115).
- **Observed baseline**: GitHub-hosted `repository/rust` took `28m 19s` on PR #115 (`28m 34s` on PR #114), exceeding OCI `repository/oracle` (`12m 3s`).
- **Pre-change 4-vCPU cold-target evidence** (`.evidence/benchmarks/rust-ci-hosted-jobs/20261203-macmini/results.csv`, Mac mini Colima `--cpus 4`):
  - `bank` (`clippy --all-targets` + `test --lib --bins`): `J1` `213.9s` (peak `4.16 GiB`) -> `J2` `122.2s` (peak `3.96 GiB`) -> `J4` `77.8s` (peak `3.88 GiB`, `2.75x`).
  - `generator` (`clippy --all-targets` + `test`): `J1` `136.7s` (peak `5.27 GiB`) -> `J2` `87.2s` (peak `5.44 GiB`) -> `J4` `64.4s` (peak `6.98 GiB`, `2.12x`).
  - Combined: `350.5s` -> `142.2s` (`2.46x`), `0` OOM/OOM-kill events.
- **Acceptance criteria**:
  - `.github/workflows/repository.yml` sets `env: { CARGO_BUILD_JOBS: "4" }` exclusively on `jobs.rust`.
  - All local scripts and OCI Docker builds retain `CARGO_BUILD_JOBS=1` default.
  - `python3 scripts/tests/run.py` (`control-plane`, including `test_workflow.py`) passes.
  - On the PR's cold GitHub-hosted `repository/rust` run, all 7 Rust-group checks pass with zero OOM kills and substantially reduced wall time (target `<= 15m`; fall back to `"2"` if any memory pressure or OOM appears on 16 GiB `ubuntu-latest`).

## Files and components that change

- `.github/workflows/repository.yml`: Add `env: { CARGO_BUILD_JOBS: "4" }` to `jobs.rust`.

## Order of work

1. **Add `CARGO_BUILD_JOBS: "4"` to `jobs.rust` in `.github/workflows/repository.yml`**
   - Files: `.github/workflows/repository.yml`.
   - Action: Add `env:` with `CARGO_BUILD_JOBS: "4"` under `jobs.rust` (preserving serial `verify --full --group rust` execution). Commit the workflow change together with the approved packet as Commit 1.
   - Proof: `python3 scripts/tests/run.py` passes and YAML parses cleanly.

2. **Review, verify, and execute workflow-change owner handoff (`docs/host-setup.md`)**
   - Files: `changes/rust-ci-hosted-jobs/review.md`.
   - Action: Author `review.md` as Commit 2 on top of Commit 1 so the agent remains the last pusher; run `python3 scripts/oracle_pr_route.py --local-change rust-ci-hosted-jobs` and `python3 scripts/repo.py verify --change rust-ci-hosted-jobs --full` (note: requires Colima Docker running for full verification, or owner confirmation on route); provide Commit 1 SHA to the owner for `git push origin <sha>:refs/heads/change/rust-ci-hosted-jobs`, then push Commit 2 and open the PR via `agent-gh`.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`/`blocked`/`not-run` checks, `repo.py status --change rust-ci-hosted-jobs` clean, and PR `repository/rust` CI green.

## Expected byproducts and cleanup

- **`.evidence/benchmarks/rust-ci-hosted-jobs/20261203-macmini/`**: Raw 4-vCPU `J1/J2/J4` logs and CSV. Owned by this change, git-ignored; **retain** as local benchmark evidence.
- No temporary Docker volumes or containers remain (all benchmark volumes were removed immediately on completion).

## Tests and proof

- `python3 scripts/tests/run.py`
- `python3 scripts/oracle_pr_route.py --local-change rust-ci-hosted-jobs`
- `python3 scripts/repo.py verify --change rust-ci-hosted-jobs --full`
- `python3 scripts/repo.py status --change rust-ci-hosted-jobs`
- PR `repository/rust` GitHub Actions cold run on `ubuntu-latest`

## Risks and mitigations

- **Risk: Memory pressure or OOM on 16 GiB `ubuntu-latest` under `J4`.**
  - *Mitigation*: Pre-validated on 4-vCPU Linux Docker (`bank` peak `3.88 GiB`, `generator` peak `6.98 GiB`, `0` OOM); if hosted CI shows memory pressure, reduce to `"2"` via a follow-up workflow handoff.
- **Risk: Agent App cannot push `.github/workflows/**`.**
  - *Mitigation*: Follow the documented `docs/host-setup.md` workflow-change handoff (Commit 1 workflow commit pushed by owner, Commit 2 `review.md` pushed last by agent).

## Rollback or recovery

- Remove `env: { CARGO_BUILD_JOBS: "4" }` from `jobs.rust` in `.github/workflows/repository.yml` (or revert the squash commit).

## Open questions

None.
