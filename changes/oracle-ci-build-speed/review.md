# Review Record — `oracle-ci-build-speed`

- **Reviewed implementation commit**: `e50cc7b` (building on `2edf985`, base `2b3dfee`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, and `changes/oracle-ci-build-speed/plan.md`.
- **Implementation verification evidence**:
  - Clean implementation commit `2edf985`: `.evidence/20261203T121320381150Z/evidence.json` (`repo.py verify --change oracle-ci-build-speed --full`, 27/27 passed, 0 failed/blocked/not-run).
  - Updated test commit `e50cc7b`: `scripts/dev/ci-rust.sh test` (12/12 `test_rust_cache.py` passed, BuildKit `A -> B -> A` 3/3 passed, 115/115 `bank` unit tests passed).
  - Final PR head verification (`review.md` included): reported separately after committing this file.

## Benchmark and Diagnostic Evidence Summary

Raw captures are stored in git-ignored `.evidence/benchmarks/oracle-ci-build-speed/20261203-prechange/` and `.evidence/benchmarks/oracle-ci-build-speed/20261203-postchange/`. No Oracle Database throughput, latency, wait time, or plan statistics are disclosed here (`REVIEW.md`).

- **Mac mini ARM64 nested-panic witness** (`.evidence/benchmarks/oracle-ci-build-speed/20261203-prechange/macmini-backtrace.txt`, `LLD 22.1.8`, `J1`, `RUST_BACKTRACE=1`):
  - `lld + line-tables-only`: **PASS** — `bank::nested_panic_witness_tests::witness_inner` (`./src/lib.rs:13:9`), `witness_outer` (`./src/lib.rs:18:9`), and `nested_panic_witness` (`./src/lib.rs:22:17`) all resolved with source file and line numbers.
  - `lld + debug=0`: **FAIL** — function names only, zero caller file/line numbers.
- **OCI ARM64 nested-panic confirmation** (`.evidence/benchmarks/oracle-ci-build-speed/20261203-postchange/oci-backtrace.txt`, `LLD 22.1.8`, `J1`, `RUST_BACKTRACE=1`):
  - **PASS** — `bank::witness_inner` (`./src/main.rs:2:22`), `bank::witness_outer` (`./src/main.rs:4:22`), and `bank::main` (`./src/main.rs:5:13`) resolved cleanly.
- **OCI ARM64 `J1` 3-arm alternating compile/link matrix** (`.evidence/benchmarks/oracle-ci-build-speed/20261203-prechange/oci-j1-matrix/results.csv`, 16 contract test targets, `2b3dfee`, `oraclelinux:9`, Rust `1.99.1`, `LLD 22.1.8`):
  - First-use priming: `baseline` `816.4s` (cgroup `memory.peak` `12.87 GB`) vs `lld + line-tables-only` `508.9s` (`-307.5s`, cgroup `memory.peak` `5.91 GB`).
  - 16-target warm-dependency rebuild (3 alternating rounds): `baseline` `404.5s / 405.9s / 405.8s` (median `405.8s`, cgroup `memory.peak` `10.52-11.03 GB`) vs `lld + line-tables-only` `152.5s / 143.9s / 142.7s` (median `143.9s`, cgroup `memory.peak` `4.29-4.49 GB`). Candidate won 3/3 paired comparisons with a **median saving of `261.9s` (`-64.5%`)**, clearing the `>= 60s` gate.
  - Unchanged rerun: `baseline` `0.93s` vs `lld + line-tables-only` `0.96s`.
  - Host memory & disk reserve: overall minimum host `MemAvailable` was `20,527,568 KiB` (`19.58 GiB`, during baseline prime) and `21,733,120 KiB` (`20.73 GiB`, during `lld + line-tables-only` rebuilds), well above the `>= 4 GiB` reserve; `cgroup oom = 0`, `oom_kill = 0`, `docker NRestarts = 0`; free disk `35.50 GB` (`>= 10 GiB`).

## Findings and Disposition

1. **Important (Independent Review): Missing OCI nested-panic capture and full Oracle group confirmation on OCI.**
   - *Disposition*:
     - Captured and saved the OCI ARM64 nested-panic backtrace confirmation (`oci-backtrace.txt`, PASS).
     - The full Oracle group wall-time and contract-suite confirmation on OCI ARM64 will be verified on the pull request's required `repository/oracle` CI job before merge (against the baseline `2b3dfee` OCI `repository/oracle` runs), with `27/27` local `--full` checks including `oracle-integration` and `mobile-browser-dates` already green.
2. **Nit (Independent Review): Host `MemAvailable` KiB-to-GiB conversion overstated (`21.73 GiB` instead of `19.58 GiB` overall / `20.73 GiB` for `line-tables-only`).**
   - *Disposition*: Fixed above (`19.58 GiB` overall minimum, `20.73 GiB` for `lld + line-tables-only`). Both clear the `>= 4 GiB` reserve with wide margin.
3. **Nit (Independent Review): Add direct `ld.lld --version` invalidation regression test.**
   - *Disposition*: Fixed in `e50cc7b` (`test_lld_version_change_rebuilds_bank` in `scripts/dev/test_rust_cache.py`), proving cache miss on linker version change followed by cache hit on repeat.

## Review Passes Summary

- **Correctness and regressions**: Pass. `lld` is scoped to Linux GNU targets (`aarch64` / `x86_64`), `[profile.dev]` uses `line-tables-only`, `[profile.release]` is untouched, `ci-rust.sh` enforces `CARGO_BUILD_JOBS=1` default, and `rust-cache.py` fingerprints `ld.lld --version` (or `<missing>`).
- **Artifact compliance**: Pass. All 7 modified/added files are inside `write_scope`; zero new code comments added (`comment-ratchet` passed).
- **Security, privacy, and safety**: Pass. No secrets, no unsafe code, no Oracle Database performance metrics disclosed.
- **Verification quality**: Pass. All local checks (`27/27`) and added cache/linker/backtrace/BuildKit witnesses pass; final PR `repository/oracle` CI run provides live OCI full-group confirmation.
- **Maintainability**: Pass. Minimal, reversible diff with automatic cache invalidation on rollback.

## Conclusion

Ready for final HEAD verification, pull request creation (subject to owner push approval), and OCI `repository/oracle` CI confirmation before owner squash-merge.
