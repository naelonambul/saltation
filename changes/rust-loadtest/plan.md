# Migrate the transfer load test suite to Rust

## Summary

Ship one native Rust `saltation-loadtest` executable and use it in the existing Compose loadtest service. Preserve the CLI, evidence and qualification contracts. Use the existing Python suite at the baseline revision as the parity reference through cutover.

## Files and components that change

- `spec.md` receives the approved change spec verbatim.
- `loadtest/Cargo.toml`, `Cargo.lock`, and `src/` define the executable and its modules. The entry point owns CLI validation and run orchestration. The workload module owns actor setup, HTTP, scheduling and scenario windows. The Oracle and host modules own their respective proofs. The evidence module owns metrics interpretation, verdicts and report serialization. The entry point composes these modules through typed inputs and results. Oracle and host modules each own their external data access and have no dependency on each other or on the Bank crate.
- `loadtest/tests/` holds Rust regressions for CLI, workload, evidence and verifier parity. `loadtest/Dockerfile` packages the binary for the existing Compose service. `loadtest/README.md` documents native and Compose usage. Python runtime files, tests and package metadata are retired after parity is proven.
- `scripts/dev/ci-loadtest.sh` and `checks.json` route locked Cargo formatting, Clippy, tests and image smoke through the existing loadtest checks. Use the existing Rust CI group and Docker toolchain.

## Order of work

1. Capture the baseline CLI, environment, report schemas, exit status rules and ordered scenario selection in `loadtest/tests/`. Reuse the Python suite's behavioral cases and reference capture to assert required fields and outcomes without requiring matching run IDs, timestamps or timing samples. Proof is `cargo test --locked --manifest-path loadtest/Cargo.toml --test cli_contract`.
2. Implement paced dispatch, scenario generation and actor preparation in `loadtest/src/workload/`. Reuse the earlier Rust sender's proven HTTP contract and monotonic scheduling. Account for every slot, enforce the in-flight limit, and distinguish missed dispatches from attempted transfers with uncertain outcomes. Preserve request context and business rejection mapping. Separate accepting a slot from timing its actual start. Move report serialization outside the timed window. Proof is `cargo test --locked --manifest-path loadtest/Cargo.toml workload`.
3. Port the independent Oracle proof and Linux host proof into `loadtest/src/oracle/` and `loadtest/src/host/`. Use the Oracle client dependency already proven by Bank, without coupling to Bank source. Demonstrate read-only consistent snapshots, typed binds for full-size attempt sets and result parity on real Oracle 19c before removing the Python implementation. Use the configured local Docker socket and existing read-only host data sources. Check the same target identity, cgroup and health rules. Port the existing success, mismatch, incomplete and deferred-close cases. Proof is `cargo test --locked --manifest-path loadtest/Cargo.toml` and the live comparisons in step 5.
4. Implement metrics, thresholds and evidence writing in `loadtest/src/evidence/` and wire the CLI in `loadtest/src/main.rs`. Keep recovery, maintenance windows and acceptance outcomes consistent. Keep request outcomes available when a later proof fails. Verify malformed configuration and missing data yield the corresponding documented incomplete result. Proof is `cargo test --locked --manifest-path loadtest/Cargo.toml`, including fixture comparisons of report data and status.
5. On Mac mini, compare the Rust CLI and the pinned Python CLI against the same isolated, uncapped Bank, Oracle and MongoDB images. Use the same fixture data, seed and request distribution for two pairs of 200 TPS × 180-second N-3 windows, with one run in each order. Log all planned, missed and late slots, actual HTTP outcomes, server coverage and independent Oracle outcomes. Require an exact Rust window and passing N-5 proof, and record any incomplete window as observed. Smoke N-1, N-2 and `all` on the same suite. Use the test-only Oracle fixture to exercise verified close and use Linux inside the Mac mini VM for target and host evidence validation. Advance only the isolated fixture clock for its ledger evidence. Evidence from the Mac mini is exploratory for the OCI deployment.
6. Switch `loadtest/Dockerfile` to the release executable and run a real workload through the unprivileged Compose entry point. Then replace the Python runtime and tests in `loadtest/` with the Rust suite, update `loadtest/README.md`, and register the Rust commands via `scripts/dev/ci-loadtest.sh` and `checks.json`. Run `scripts/dev/ci-loadtest.sh lint`, `scripts/dev/ci-loadtest.sh test` and `python3 scripts/repo.py verify --change rust-loadtest --full`. Review the candidate against `REVIEW.md`.

## Expected byproducts and cleanup

Cargo intermediates stay in ignored target directories. Retain run logs, raw reports, fixture evidence, and validation output in ignored `.evidence/benchmarks/rust-loadtest/` and the repository verification evidence directory. Use a uniquely named, task-owned local Compose stack, loopback ports and synthetic volumes. Record project and resource IDs. Stop its containers on exit and retain its volumes for reproduction. Keep the change worktree and the earlier sender prototype and measurements available for comparison. Keep temporary secret files restricted to the test operator and delete them when the isolated fixture no longer needs them.

## Tests and proof

- Compare CLI defaults, accepted arguments, exit statuses and mandatory report fields. Exercise incomplete reports caused by missing host data, missing Oracle proof, malformed metrics and partial workloads.
- Exercise absolute deadlines, fractional and preset windows, bounded in-flight work, a late start, a missed dispatch, and drain. Test Bank wire and outcome parity with a deterministic fixture.
- Prove account and ledger proof parity, idempotent outcomes, business rejection, unknown outcomes, duplicate movements and close confirmation independently of Bank calculations. Prove private target binding and workload resource evidence on Linux.
- Build the production image and verify an exploratory load run using the same Compose invocation operators already use. Run the full registered repository checks. Keep raw Oracle measurements local.

## Risks and mitigations

The Oracle bulk bind and consistent snapshot semantics are the riskiest parity point. Test with 36,000 attempts and exercise both open and closed business dates on Oracle 19c before release. Treat missing rows, stale data, bind errors and unknown outcomes as incomplete or failed under the existing rules. Compare Docker and cgroup edge cases against the Python reference fixtures and Linux runtime evidence. Retain each proof failure and dispatch miss in private evidence.

A separate CLI crate that coordinates several separately published verifier and sender crates would add versioned interfaces across modules maintained and shipped together. Use one deployable crate with private modules and typed orchestration boundaries.

## Rollback or recovery

Redeploy the previous loadtest image or run the baseline executable from its checkout. Preserve existing evidence directories and investigate partial dispatches before repeating a scenario.

## Open questions

None for the migration scope. The primary OCI qualification remains a separate run.
