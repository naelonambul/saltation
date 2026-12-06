# Generator

`saltation-gen` is a single Rust binary (`generator/src/`, built by `generator/Dockerfile`) used across Base Compose, Mac mini integration tests, OCI ARM64 synthetic runs, and the native x86-64 VMware lab. See the [OCI launch commands](../docs/dev-host.md#fresh-synthetic-generator-runs-on-oci-arm64).

## Building the Rust image

From the repository root:

```sh
docker build --platform linux/arm64 --provenance=false -t saltation/generator:local generator
```

## Run model & label integrity

`saltation-gen` uses a single-writer fresh-run model backed by MongoDB `truth`:

- Each run writes its manifest, roster, and pre-dispatch ground-truth labels (`truth.labels`) before sending HTTP traffic.
- Interrupted or failed runs remain marked incomplete and are rejected for reuse; discard incomplete runs and rerun with a fresh `--run-id` so partial runs never contaminate ML training labels.
- Stage 6 uses an explicit handoff from a completed backfill run to live mode (`run-backfill`, `run-live`, `run-backfill-live`).
- `saltation-gen generator-mydata` persists its planned actor/M2 roster, pre-dispatch labels, and completion summary (`operations_completed`, `attempts_confirmed`, `attempts_uncertain`, `labels_written`). Tokens stay in memory and credentials resolve from `truth.roster`.

## OCI verification

For an isolated OCI run, use `generator/tests/oci-default-qualification.sh` with `preflight`, `qualify`, or `fault-outbox`, each with its own Compose project and private evidence directory. Use `verify EVIDENCE_DIR` to re-run evidence checks.

## Checks

```sh
CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh lint
CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh test
SALTATION_TEST_MONGO_URI=mongodb://127.0.0.1:PORT \
  cargo test --jobs 1 --locked --manifest-path generator/Cargo.toml --test boundary_contracts -- --include-ignored
```
