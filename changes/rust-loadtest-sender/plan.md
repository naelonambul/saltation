# Rust sender for transfer load tests

## Summary

Add `--sender rust` to the existing load test CLI. Python continues to prepare synthetic actors, select the workload, collect metrics, run Oracle and host checks, and write the reports. The Rust subprocess drives each selected transfer window. Existing invocations retain the Python default and operators can explicitly select it for comparisons.

## Files and components that change

- `spec.md` receives the approved change spec verbatim.
- `loadtest/rust-sender/` contains a standalone Cargo binary, a lockfile and scheduler and HTTP tests. It uses Tokio, reqwest, and the existing Bank HTTP wire contract.
- `loadtest/saltation_loadtest/rust_sender.py` manages the subprocess and validates its workload accounting and outcomes. `runner.py` owns shared measurement, metrics and result construction. `scenarios.py` and `cli.py` pass the sender selection from the CLI through N-1, N-2, N-3 and `all`.
- `loadtest/tests/` proves the selection, response parity and subprocess failure paths. `loadtest/Dockerfile` packages the binary, `scripts/dev/ci-loadtest.sh` adds Cargo checks to the registered loadtest checks, and `loadtest/README.md` documents native and container usage.

## Order of work

1. In `loadtest/rust-sender/`, implement monotonic absolute deadlines for the prescribed and existing custom rates and fractional durations. Preserve the Python window boundary, tolerance, maximum in-flight requests and drain semantics. Timestamp actual send entry and account for every slot as dispatched or missed. Return an attempt and its sequence for each dispatch, retaining request and transaction IDs, classification and elapsed time. Exercise timing and admission with a controlled clock, and test the HTTP contract against a local fixture. Proof is `cargo test --locked --manifest-path loadtest/rust-sender/Cargo.toml`.
2. In `loadtest/saltation_loadtest/{rust_sender,runner,scenarios,cli}.py`, resolve the binary before generating test data. Keep HTTP and Oracle credentials out of command arguments and evidence. Send the minimum per-window actor data and the reproducible pair schedule over stdin. Verify sequence uniqueness, planned slot counts, attempt identity and shape before constructing the common result. Missing, failed or invalid sender output marks the run incomplete, including partial dispatches, and the child is reaped on cancellation. Reuse Python's server scrapes and Oracle verification path for both senders. Proof is `scripts/dev/ci-loadtest.sh test`, including a test for binary failure with no fallback.
3. In `loadtest/Dockerfile`, build a locked release binary in a Rust stage compatible with the existing runtime base, and test selection in the final unprivileged image. Add Cargo formatting, Clippy and tests to the existing loadtest lint and test dispatch in `scripts/dev/ci-loadtest.sh`. Document the native build command and the packaged sender in `loadtest/README.md`. Proof is `scripts/dev/ci-loadtest.sh lint`, `scripts/dev/ci-loadtest.sh test`, and a final-image CLI smoke run.
4. On the Mac mini, run the normal CLI against a local isolated Bank, Oracle and MongoDB stack. Use the same image, seed, 200 TPS and 180-second window for both senders, and repeat with reversed order. Record expected and actual sends, misses, late sends, delay percentiles, server counts and Oracle request, ledger and daily close results. Produce at least one complete Rust window with all 36,000 slots and prove compatible N-5 evidence; record any incomplete window and the classified miss reason. Also smoke N-1 and N-2 sender selection. Record the exploratory Mac result independently of OCI qualification. Run `python3 scripts/repo.py verify --change rust-loadtest-sender --full` and review the candidate against `REVIEW.md`.

## Expected byproducts and cleanup

Keep native Cargo outputs in the ignored target directory. Store raw test, timing and Oracle evidence in ignored `.evidence/benchmarks/rust-loadtest-sender/` and normal verification output under `.evidence/`. Use a uniquely named local Compose project, task-owned synthetic volumes and private loopback endpoints. Capture the project name, network and volume IDs. Stop its containers after measurement and retain its volumes for reproduction pending owner cleanup. Remove per-run subprocesses at exit. Keep the dedicated worktree while the change is active.

## Tests and proof

- Check normal and missed slots, overdue worker starts, a full in-flight limit, end-of-window drain, configured rate and duration, and invariant counts under a controlled clock. Check the request payload, headers and response classification against the Python sender.
- Check CLI selection for each workload and consistent evidence when the Rust binary is missing, exits unsuccessfully or returns invalid records. Verify Python's existing default invocation and Oracle inputs.
- Measure Mac mini dispatch at 200 TPS using the production CLI and retain full run and Oracle proof. Confirm the caller can run the packaged binary inside the image.

## Risks and mitigations

Keep the dispatcher in a standalone Cargo binary so the Python CLI retains ownership of scenario and evidence logic. An in-process Python extension was considered and would bind native library packaging to the Python ABI while expanding the failure surface of the evidence process. Keep sending and recording in the subprocess and move serialization off the timed dispatch loop. Tokio and OS scheduling can still miss deadlines. Keep the existing eligibility rules and classify missed slots so timing failures can be investigated.

## Rollback or recovery

Use `--sender python` to select the reference implementation. An incomplete Rust run receives its own evidence and exits without starting a replacement workload.

## Open questions

None for initial opt-in delivery.
