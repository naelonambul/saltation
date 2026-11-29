# Migrate the synthetic generator to Rust

## Summary

Build one ARM64 Rust `saltation-gen` candidate. Develop and compare it with the Python baseline at `0a4bdf195e88f00976673856e7c39dc99de701af` on Mac mini, then verify the same image digest on OCI ARM64. Preserve the Bank wire contract, seeded workload, truth data and Stage 6 recovery behavior. Python remains the default for both current delivery paths.

## Files and components that change

- Carry the approved specification verbatim to root `spec.md`.
- `generator/Cargo.toml`, `Cargo.lock` and `src/` define the executable. The application wires feature entry points. Feature modules own seeding, normal activity, scenario and lookalike planning, and Stage 6 execution. Shared modules own Bank HTTP, MongoDB truth and journal access, and common persona and configuration types. Use private modules and explicit interfaces. Keep the Bank client and truth store independent.
- `generator/tests/` holds CLI, contract, deterministic planning, journal, and live fixtures. Keep the Python package and lockfile as the delivered default and pin the reference revision for comparison.
- `generator/Dockerfile.rust` delivers a non-root ARM64 candidate with the existing entry point and environment. `generator/compose.rust.yml` selects the candidate by digest for a task-owned project. `generator/README.md` documents the Mac mini comparison, OCI candidate run and evidence paths.
- `scripts/dev/it-oracle.sh` supports an explicit candidate mode that runs Rust fixtures and the existing independent Bank-side verifier invocations. The standard Python path keeps its existing commands. Add `scripts/dev/ci-generator.sh` and Rust checks in `checks.json` for the candidate and keep the existing Python, contract and Oracle checks.

## Order of work

1. Capture the Python reference in `generator/tests/` before porting. Cover command names, defaults, required arguments, environment, exit behavior and manifest shape. Freeze representative seed inputs, normalized Bank request and truth records, Stage 6 plan digests and boundary cases. Keep stable IDs, labels and ordering rules intact in comparisons. Normalize generated request IDs only where the baseline intentionally creates fresh IDs and preserve correlation across records. The pinned Python test suite passed 309 cases during preparation. Verify the reference with `cargo test --locked --manifest-path generator/Cargo.toml --test cli_contract`.
2. Port the Bank HTTP and MongoDB truth and journal boundaries in `generator/src/shared/`. Verify typed operations against the checked-in OpenAPI contracts, stable retry IDs, journaled acknowledgement before HTTP, resume identity, exclusive ownership, stale-owner fencing and ambiguous writes. Use real MongoDB for claim races and partial-write recovery. Check Rust runtime imports against the approved ownership rules. Verify with `cargo test --locked --manifest-path generator/Cargo.toml --test boundary_contracts`.
3. Port seeding, personas, normal activity, scenario plans and lookalikes in `generator/src/features/` and shared persona code. Preserve deterministic RNG and canonical serialization where their output affects actor, operation, slot or checkpoint identity. Compare ordered work items, terminal outcomes, totals and hashes for fixed clocks and seed inputs, including scaled and default settings. Verify with `cargo test --locked --manifest-path generator/Cargo.toml --test workload_parity`.
4. Port Stage 6 execution and CLI wiring in `generator/src/features/` and `generator/src/app/`. Preserve KST pacing, the maintenance window, outbox hysteresis, checkpoint fences and backfill-to-live recovery. Reject incompatible journals before a claim, clock change or workload request. Verify duplicate start, a lost claim or operation acknowledgement, exact exited-owner takeover, label-write failure before send, and cutover recovery. Verify with `cargo test --locked --manifest-path generator/Cargo.toml --test stage6_recovery`.
5. Add `generator/tests/` integration fixtures and an explicit candidate mode in `scripts/dev/it-oracle.sh`. Build the OCI-targeted ARM64 image on Mac mini and record its digest. Run the Python baseline and Rust candidate on the same Mac mini with identical Bank, Oracle and MongoDB image revisions and fresh equivalent state for each run. Run sequentially and keep image/host settings and scaled inputs fixed. Compare planned work, persisted labels and terminal outcomes, and capture generator CPU, peak memory and elapsed time. Run `SALTATION_IT_GENERATOR_IMAGE=<candidate> scripts/dev/it-oracle.sh <target>` separately for `generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios` and `generator-lifecycle`. Run a representative workload through the non-root Compose entry point using `generator/compose.rust.yml`. Require the existing Bank-side checks to pass for each candidate proof. Keep benchmark reports private under `.evidence/`. Record any resource-constrained or incomplete proof with its actual outcome.
6. After Mac mini parity passes, transfer the verified ARM64 image to OCI and check the same image digest before starting it. Use a uniquely named Compose project, separate synthetic volumes, loopback-only listeners and its own business clock. Run `generator/tests/oci-candidate.sh` against the candidate override to exercise representative backfill, cutover, live activity and fenced restart. Compare manifests and truth reconciliation with the Mac mini proof. Record workload, throughput, container CPU, peak memory, health and restarts alongside the OCI host budget and effective limits. Retain a failed or incomplete result if required evidence is missing. Keep the default deployment running on its existing image.
7. Run `scripts/dev/ci-generator.sh lint`, `scripts/dev/ci-generator.sh test` and `python3 scripts/repo.py verify --change rust-generator --full`. Review the candidate and both environments' evidence against `REVIEW.md`. Report compatibility and the representative OCI result separately from full N-4/N-7/N-8 qualification.

## Expected byproducts and cleanup

- Use the active `/Users/ckh/repos/saltation-rust-generator` worktree and retain it through review. Keep the pinned Python source in Git. Any Python reference checkout, locked environment or test-runner files created for parity may live below a task-owned ignored evidence directory or in a uniquely named temporary directory. Keep reference inputs and reproducibility metadata, then remove disposable environments only after checking ownership and use.
- Put raw parity reports, fixture IDs, driver logs, failure traces, resource captures and validation output under `.evidence/benchmarks/rust-generator/<run-id>/` and the standard repository evidence directories. Keep build intermediates in ignored Cargo target directories or in named test caches. Keep credentials in restrictive temporary files or environment variables. Remove those files after the fixtures stop.
- Use isolated, task-owned loopback Compose projects and synthetic volumes. Record image, container, network and volume IDs. Stop their containers after validation and retain volumes needed for reproduction. Create separate task-owned projects on Mac mini and OCI. Record the candidate image digest in both environments. Retain the OCI run evidence in the local private evidence directory. Preserve shared services, volumes and operator data.

## Tests and proof

- Check equivalent requests and persisted truth under deterministic clocks. Cover customer versus account subjects, B/C pair labels, the payer-only term-open rule, card and ATM context, normal sessions, and lookalikes. Validate MongoDB types, indexes, expected journal fields and exact writes across retries.
- Prove ownership fencing, idempotent replay, pre-label-before-send, no dispatch during maintenance or outbox pause, and safe recovery after a lost cutover response.
- Prove feature dependency direction and OpenAPI conformance with registered checks. Verify the ARM64 Compose candidate on both hosts. The OCI proof requires a completed representative backfill and live window, reconciled manifests and truth, fenced restart, and captured health and resource evidence. Replacement of the default deployment requires the full-year and 24-hour acceptance workload under N-4/N-7/N-8.

## Risks and mitigations

- The Python random algorithm and serialization shape affect persisted identity. Compare reference vectors at several seeds, configurations and wave boundaries. When equality fails, inspect the first differing plan or byte before measuring live workloads.
- MongoDB acknowledgement and lease ordering can change under a driver port. Exercise lost acknowledgements and competing claims against real MongoDB. Compare the resulting Bank and truth evidence before OCI verification.
- A single flat crate with one scenario module for all operations was considered. It would give planning and lifecycle code direct access to transport and journal details. Use one executable with separated feature ownership and private shared interfaces.
- Some existing integration harnesses execute Python inside the production generator image. Run Rust fault injection in test fixtures and preserve independent Bank-side verification. Keep the default Python fixture path available.

## Rollback or recovery

Stop the candidate fixture if validation fails. Resume only with the run's recorded implementation revision and compatible identity, or use a fresh synthetic fixture. Keep the default Python deployment available and preserve the run journal and partial evidence.

## Open questions

None for candidate verification. Default deployment replacement and the native x86-64 port remain follow-up work.
