# Implementation Plan

## Summary

Make Classic the default documented Compose path. Give the optional Iggy, RustFS, Lakekeeper and iggy-connect stack an explicit filename. Run one Classic ML baseline at a time against an already exported local Parquet snapshot.

## Files and components that change

1. Move `infra/compose/platform.yml` intact to `infra/compose/rust-platform.yml`. Keep the Rust profile name, service names, volumes, credentials contract and budget phase names stable.
2. Add `ml` under its own `ml` profile in `infra/compose/classic.yml`. Build `../../ml` as `saltation/ml:local` and inherit the Dockerfile’s `saltation-ml` entrypoint. Use per-run bind mounts for read-only snapshot inputs and a separate writable model output. The service needs no dependencies, Rust credentials or network access. Set its limits in `infra/compose/classic-limits.yml` to 0.40 vCPU and 1g, matching the existing Rust ML allocation.
3. Update the renderer path and CLI help in `scripts/ops/check_compose_budget.py`, the only current filename references under `scripts/ops/`. Update its Classic static matrix, runtime inventory, planned-driver handling and `scripts/ops/test_compose_budget.py` together. Keep Python under `scripts/` comment-free and docstring-free.
4. Update both Rust overlay references in `docs/dev-host.md` and document the Classic sequence below.

## Order of work

1. Rename the Rust overlay and update its consumers together. Render it with the same core file, project and profiles to check service identity.
2. Add Classic ML and define `classic-ml` as CLASSIC_BASE plus one ML one-off. Derive `classic-security-ml` through the existing Snort overlay phase expansion. Require the exclusive ML profile, reject automatic dependencies on ML and reject ML dependencies outside its phase.
3. Extend Classic runtime preflight to accept `--classic --plan-driver ml` with optional `--security`. Require the exact base inventory, budget actual connectors, and reject a second ML job or overlap with bronze, its Hadoop/YARN services, generator or loadtest. Keep Rust ML preflight tied to the Rust overlay and its existing dependencies.
4. In the runbook, use the same project and core, Classic, Classic bank and Classic limits files throughout, adding security.yml when deployed. Finish export, stop bronze and its storage services, and finish any load driver. Serialize job launches through one operator. Preflight immediately before each launch with the actual connector declaration. Use targeted `run --rm --no-deps` with read-only input and writable output mounts and pass the subcommand after `ml`. Show both invocations:
   - `fds-baseline --snapshot-dir /inputs/fds --model-version V1 --output-dir /outputs` with a complete bank feature export.
   - `ids-baseline --snapshot-dir /inputs/ids --labels /inputs/labels.json --split-cutoff <ISO-datetime> --snapshot-id <id> --model-version V2 --output-dir /outputs`. Use the matching label file and cutoff. Fixture runs can supply `--fixture-id` in place of the snapshot ID.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Input snapshot and labels | Export owner | Through reproducibility window | Owner releases export | Losing training provenance |
| Versioned model and reports | Run operator | Through evaluation and rollback | Owner retires version | Losing published results |
| ML one-off | Run operator | Until exit | Compose run with --rm | Keep all intended outputs on host mount |

## Tests and proof

The Classic server limits sum to 2.69 vCPU and 13,296 MiB across Oracle, Mongo, both bank services, web, observability and Kafka. Include the checker’s 0.15 vCPU / 128 MiB connector reservation once. ML adds 0.40 vCPU / 1,024 MiB and Snort adds 0.20 vCPU / 256 MiB. One MiB is 1,048,576 bytes.

| Static phase | vCPU | Bytes | CPU remaining to 3.90 | Bytes remaining to 22,000,000,000 |
|---|---:|---:|---:|---:|
| classic-ml | 3.24 | 15,149,826,048 | 0.66 | 6,850,173,952 |
| classic-security-ml | 3.44 | 15,418,261,504 | 0.46 | 6,581,738,496 |

During implementation, render Classic with and without security and assert these exact totals against the merged limits. Test both planned and active one-offs, wrong profile or container type, duplicate ML, each forbidden overlap, missing Snort in security mode and rejection just above either cap. Retain the Rust phase and preflight tests. Run each baseline sequentially with a known compatible export, check exit success and inspect the versioned output on the host. Verify the input mount is read-only and UID 10001 can publish to the output directory. Obtain independent review of phase accounting and concurrency checks.

## Risks and mitigations

Compose profiles and preflight do not lock concurrent launches. Keep one launch authority for all batch phases. Exact static totals bound container allocations, while successful model publication on a representative export establishes whether 1g suffices for that workload.

## Rollback or recovery

Stop the one-off, preserve mounted inputs and outputs, and revert the Classic service, budget changes and runbook together. Restore the old Rust filename and its callers together using the original Compose project. Preserve existing volumes.

## Open questions

The Infra row at `spec.md:163` explicitly names `platform.yml`. Leaving it untouched is acceptable for this plan draft. The implementation needs an owner-authorized `--with-spec` follow-up to reconcile the published path and Classic default. The current packet scope excludes the root specification.
