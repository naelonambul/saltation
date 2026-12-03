# Implementation Plan

## Summary

Reduce Bank Rust integration-test compile and link time on OCI ARM64 CI without weakening `CARGO_BUILD_JOBS=1`, cache freshness guarantees, or panic stack-trace usability.

This change:

1. Measures `baseline` vs `lld + line-tables-only` vs `lld + debug=0` at `J1` on OCI ARM64 (with cgroup-v2 aggregate memory and host `MemAvailable` sampling) and validates nested panic backtraces on Mac mini Colima ARM64 before finalizing the profile choice.
2. Installs `lld` in `bank/Dockerfile` (`dev` stage), configures Linux `aarch64` / `x86_64` builds in `bank/.cargo/config.toml` to link with `-fuse-ld=lld`, sets `[profile.dev] debug = "line-tables-only"` in `bank/Cargo.toml` (preferred whenever both candidates meet the thresholds), and enforces `CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-1}` in `scripts/dev/ci-rust.sh` to match `it-oracle.sh` and `bank/Dockerfile`.
3. Extends `scripts/dev/rust-cache.py` to include linker identity (`ld.lld --version` when present) in the cache fingerprint so linker upgrades cleanly invalidate cached `bank` artifacts, and adds deterministic cache/fingerprint/nested-panic witness tests in `scripts/dev/test_rust_cache.py` and `scripts/dev/test_rust_cache_image.py`.

Out of scope: `CARGO_BUILD_JOBS=2` adoption, `it-release` Docker profile changes, `browser-dates` DB lifetime merging, and 2-lane parallel Oracle execution.

## Baseline, metrics, and acceptance criteria

- **Baseline revision**: `2b3dfee1306b3a178e70a7c056306627684e9e12` (`main`), `oraclelinux:9`, Rust `1.99.1`, `CARGO_BUILD_JOBS=1`.
- **Environments**:
  - **OCI ARM64 (`ssh oracle`, 4 vCPU Ampere, 24 GiB RAM)** — authoritative Go/No-Go gate for compile/link speedup and aggregate memory.
  - **Mac mini ARM64 (Colima Linux ARM64 Docker)** — pre-flight gate for nested panic backtraces and cache correctness witnesses.
- **Measurement protocol**:
  - Pin commit, base image digest, Rust toolchain, 16-target contract test list, runner load, and starting DB state.
  - Prime dependencies separately per arm, then clean only `bank` (`cargo clean --package bank --locked`) before each timed 16-target warm-dependency rebuild.
  - Run at least 3 matched comparisons in alternating arm order and retain every sample.
  - Record monotonic wall seconds separately for: first-use priming, warm-dependency 16-target rebuild, unchanged rerun, and full Oracle group.
  - For aggregate memory on OCI, run the test container and BuildKit worker in fresh cgroup-v2 scopes; read `memory.peak`, effective `memory.max`, and start/end `memory.events` (`oom`, `oom_kill`) deltas before removal, plus 1-second host `/proc/meminfo` `MemAvailable` sampling and service restart checks.
  - Store all raw captures and logs under git-ignored `.evidence/benchmarks/oracle-ci-build-speed/<run-id>/`. Do not record Oracle Database timing or wait statistics in tracked files, `review.md`, or PR text (`REVIEW.md`).
- **Numeric Go / No-Go thresholds**:
  - **Speedup (`J1`, OCI)**: Candidate wins every paired warm-dependency 16-target rebuild comparison, achieves a median saving of at least `60 s` on that rebuild, and reduces (or does not regress) full Oracle group wall time. Prefer `lld + line-tables-only` whenever both candidates qualify.
  - **Memory reserve (OCI)**: Minimum host `MemAvailable >= 4 GiB` throughout every sample, `0` new cgroup `oom` / `oom_kill` events, and `0` killed or restarted host services.
  - **Disk reserve (OCI)**: At least `10 GiB` free filesystem space after priming and builds.
  - **Backtrace usability**: Deliberate nested Bank panic with `RUST_BACKTRACE=1` inside the Cargo container prints recognizable Bank caller frames with source file paths and line numbers (panic-site line alone fails). Verified on Mac mini first, then confirmed once on OCI.
  - **Correctness**: Identical contract test suite passes; all cache/fingerprint/image witnesses pass; baseline rollback works cleanly.

## Files and components that change

- `bank/Dockerfile`: Install `lld` in the `dev` stage (keeping `CARGO_BUILD_JOBS=1` and the guarded BuildKit cache mount unchanged).
- `bank/.cargo/config.toml`: Configure `-C link-arg=-fuse-ld=lld` for `aarch64-unknown-linux-gnu` and `x86_64-unknown-linux-gnu`.
- `bank/Cargo.toml`: Set `[profile.dev]` `debug = "line-tables-only"` (leaving `[profile.release]` and argon2/blake2 overrides unchanged).
- `scripts/dev/ci-rust.sh`: Pass `-e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"` into `cargo_container` so all Rust wrappers enforce `J1` uniformly.
- `scripts/dev/rust-cache.py`: Include linker identity (`ld.lld --version` when `ld.lld` is available) in `fingerprint()` so linker binary changes invalidate cached `bank` artifacts.
- `scripts/dev/test_rust_cache.py`: Add unit tests verifying compile-flag/config invalidation, `backfill -> live` selector reuse, `CARGO_BUILD_JOBS` fingerprint stability without running `J2`, and nested-panic backtrace visibility under `RUST_BACKTRACE=1`.
- `scripts/dev/test_rust_cache_image.py`: Verify the BuildKit `A -> B -> A` old-timestamp image-content witness still passes with the updated `bank/Dockerfile`.

## Order of work

1. **Mac mini pre-flight backtrace witness (read-only measurement)**
   - Files: none (scratch experiment under `.evidence/benchmarks/oracle-ci-build-speed/`).
   - Action: In Colima ARM64 Docker at `J1`, verify invoked linker version and run a deliberate nested Bank panic with `RUST_BACKTRACE=1` inside the Cargo container for `lld + line-tables-only` and `lld + debug=0`. Confirm whether Bank caller frames include expected file paths and line numbers.
   - Proof: Saved stderr capture under `.evidence/benchmarks/oracle-ci-build-speed/<run-id>/macmini-backtrace.txt` showing Bank caller frames.

2. **OCI ARM64 `J1` 3-arm benchmark & cgroup-v2 memory gate (read-only measurement)**
   - Files: none (raw captures under `.evidence/benchmarks/oracle-ci-build-speed/`).
   - Action: On `ssh oracle` at `2b3dfee`, run >= 3 alternating matched comparisons of `baseline`, `lld + line-tables-only`, and `lld + debug=0` at `J1` with fresh cgroup-v2 scopes, `memory.peak` / `memory.events`, and 1-second `/proc/meminfo` `MemAvailable` sampling. Verify Go/No-Go thresholds before editing tracked files. If `lld + line-tables-only` fails the speedup threshold or requires a different setting, stop and revise this plan before implementing.
   - Proof: Raw JSON/text captures under `.evidence/benchmarks/oracle-ci-build-speed/<run-id>/oci-j1-matrix/`.

3. **Configure `lld` and `line-tables-only` in Bank build files and wrapper**
   - Files: `bank/Dockerfile`, `bank/.cargo/config.toml`, `bank/Cargo.toml`, `scripts/dev/ci-rust.sh`.
   - Action: Add `lld` to `bank/Dockerfile` `dev` stage, add `bank/.cargo/config.toml` for Linux targets, set `[profile.dev] debug = "line-tables-only"` in `bank/Cargo.toml`, and forward `CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}"` in `scripts/dev/ci-rust.sh`.
   - Proof: `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy` passes inside `saltation/bank-dev:local` and confirms `ld.lld` is invoked.

4. **Update `rust-cache.py` linker fingerprinting and witness tests**
   - Files: `scripts/dev/rust-cache.py`, `scripts/dev/test_rust_cache.py`, `scripts/dev/test_rust_cache_image.py`.
   - Action: Record `ld.lld --version` (when present) in `rust-cache.py` `fingerprint()`, and add tests covering repeat hit, compile-flag/config invalidation, source invalidation, `backfill -> live` selector reuse, `CARGO_BUILD_JOBS` fingerprint stability, nested-panic caller frames under `RUST_BACKTRACE=1`, and BuildKit `A -> B -> A` image content freshness.
   - Proof: `scripts/dev/ci-rust.sh test` passes.

5. **Full verification and OCI confirmation**
   - Files: `changes/oracle-ci-build-speed/review.md` (after verification).
   - Action: Run `python3 scripts/oracle_pr_route.py --local-change oracle-ci-build-speed` and `python3 scripts/repo.py verify --change oracle-ci-build-speed --full` on the clean implementation commit; confirm 1x nested-panic witness and full Oracle group timing/cgroup-memory check on OCI; author `review.md`, commit, and re-run completion verification on the final HEAD.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`, `blocked`, or `not-run` checks and `python3 scripts/repo.py status --change oracle-ci-build-speed` clean.

## Expected byproducts and cleanup

- **`.evidence/benchmarks/oracle-ci-build-speed/<run-id>/`** (Mac mini and OCI local workspace): Raw timing, linker-version, backtrace, and cgroup-v2 memory captures. Owned by this change, git-ignored; **retain** as local benchmark evidence. Deletion risk: low (regenerable), do not commit.
- **Temporary benchmark Docker images/containers** (`saltation/bench-lld:*`, `saltation/cache-witness:*`, temporary systemd/cgroup scopes on OCI): Created during Step 1, Step 2, and `test_rust_cache_image.py`. Owned by this change; **remove** immediately on test/benchmark exit via `docker rm -f` / `docker image rm`. Deletion risk: low if strictly scoped to task-created tags/names; never delete `saltation/oracle-ee:19.19`, `mongo:8.0.38`, or live `saltation` volumes.
- **Shared Cargo target volume (`saltation-cargo-target-guarded-v1`)**: Existing shared CI/local cache volume. First run after `bank/.cargo/config.toml` and `bank/Cargo.toml` changes will invalidate and rebuild `bank` (and re-prime dependencies for the new dev debuginfo level). **Retain**; never delete the volume.

## Tests and proof

- `scripts/dev/ci-rust.sh fmt`
- `scripts/dev/ci-rust.sh clippy`
- `scripts/dev/ci-rust.sh test` (runs `test_rust_cache.py`, `test_rust_cache_image.py`, `test_cargo_container.sh`, and `cargo test --locked --lib --bins`)
- `python3 scripts/oracle_pr_route.py --local-change oracle-ci-build-speed`
- `python3 scripts/repo.py verify --change oracle-ci-build-speed --full`
- `python3 scripts/repo.py status --change oracle-ci-build-speed`
- Mac mini and OCI `RUST_BACKTRACE=1` nested-panic witness + OCI `J1` 3-arm timing & cgroup-v2 memory captures in `.evidence/benchmarks/oracle-ci-build-speed/<run-id>/`

## Risks and mitigations

- **Risk: `lld` unavailable or mismatched in Oracle Linux 9 repo.**
  - *Mitigation*: Verified in prior ARM64/x86-64 container tests (`dnf -y install ... lld`); Step 1/2 explicitly capture `ld.lld --version` and actual linker invocation before editing tracked files.
- **Risk: Reduced debuginfo (`line-tables-only`) hides caller frames in panic backtraces.**
  - *Mitigation*: Dedicated nested-panic witness with `RUST_BACKTRACE=1` inside the Cargo container on Mac mini (Step 1) and OCI (Step 5), plus automated unit test in `test_rust_cache.py`.
- **Risk: Stale cached artifacts reused across linker change.**
  - *Mitigation*: `rust-cache.py` already hashes `bank/.cargo/config.toml` and `bank/Cargo.toml`, and Step 4 adds `ld.lld --version` to `fingerprint()`.
- **Risk: `comment-ratchet` failure from comments in Python/TOML/shell.**
  - *Mitigation*: Add zero new code comments in modified Python/Rust files; run `repo.py verify --full` (includes `comment-ratchet`).
- **Risk: Accidentally committing Oracle DB performance timings.**
  - *Mitigation*: Keep all raw benchmark captures in `.evidence/benchmarks/oracle-ci-build-speed/` and report only Rust compile/link/CI wall times and pass/fail outcomes in `review.md` and PR text.

## Rollback or recovery

- Revert the squash commit of `oracle-ci-build-speed` (or open a follow-up change restoring `bank/Dockerfile`, `bank/Cargo.toml`, removing `bank/.cargo/config.toml`, and restoring `scripts/dev/*`).
- On the next build, `rust-cache.py` detects the changed manifest/config/linker fingerprint and runs `cargo clean --package bank --locked` automatically; no manual volume deletion is required.

## Open questions

None. Numeric thresholds (`>= 60 s` median warm-dependency 16-target rebuild saving at `J1`, `MemAvailable >= 4 GiB`, `0` OOM/restarts, `>= 10 GiB` free disk) are proposed above for owner confirmation upon plan approval.
