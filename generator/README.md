# Generator

`saltation-gen` is a single Rust binary (`generator/src/`, built by `generator/Dockerfile`) used across Base Compose, Mac mini integration tests, OCI ARM64 synthetic runs, and the native x86-64 VMware lab. See the [OCI launch and rollback commands](../docs/dev-host.md#fresh-synthetic-generator-runs-on-oci-arm64).

## Building the Rust image

From the repository root:

```sh
docker build --platform linux/arm64 --provenance=false -t saltation/generator:local generator
```

## Resumable `generator-mydata`

`saltation-gen generator-mydata` persists its planned actor/M2 roster, pre-dispatch journal entries, and progress in MongoDB `truth`. On interruption, rerun with the same `--run-id` and original inputs to recover journaled work and preserve M2 two-party pairings.

If an abrupt exit leaves an owner claim, first confirm that the previous generator process has exited. Read `owner` from the `truth.runs` document whose `_id` is the run ID and `kind` is `generator-mydata`, then pass that token as `--recover-exited-owner <OWNER>` when rerunning. For example, in `mongosh`:

```javascript
db.getSiblingDB("truth").runs.findOne(
  { _id: "<RUN_ID>", kind: "generator-mydata" },
  { _id: 1, owner: 1 }
)
```

Fault-injection recovery tests live in `generator/tests/mydata_driver.rs`.

MyData recovery uses a bounded `truth.runs` manifest and separate
`truth.mydata_actors`, `truth.mydata_operations`, and `truth.mydata_attempts`
collections. Generation-scoped records become visible through a fenced manifest
publication, supporting standalone MongoDB. Resume checks
the journal schema, build and workload identity, inputs, ordered actor plan,
and operation plan before sending HTTP traffic, including completed-run reuse.
Legacy embedded journals are rejected; use a new run ID instead of attempting
automatic migration.

The summary reports `operations_completed` for completed logical product and
read operations, `attempts_confirmed` for confirmed dispatch attempts (including
logins), `attempts_uncertain` for attempts whose completion was not durably
confirmed, and `labels_written` for unique label keys. An uncertain attempt is
not proof that the server received a request. Product replays retain their
request IDs and idempotency keys; each new login receives a fresh pre-labeled
request ID. Tokens stay in memory, and credentials are resolved from
`truth.roster` instead of being stored in the journal.

## Historical Mac mini Python-vs-Rust comparison

The legacy Python `saltation_gen` package is retired from `main`. To reproduce the historical Python-vs-Rust comparison, check out the frozen Python reference revision (`0a4bdf195e88f00976673856e7c39dc99de701af`) into a separate directory to build `saltation/generator:python-reference-mac`, and build the current Rust image from `generator/Dockerfile`:

```sh
python_ref_dir="$(mktemp -d)"
git archive 0a4bdf195e88f00976673856e7c39dc99de701af generator | tar -x -C "$python_ref_dir"
docker build --platform linux/arm64 -t saltation/generator:python-reference-mac "$python_ref_dir/generator"
docker build --platform linux/arm64 --provenance=false -t saltation/generator:rust-candidate-mac generator
candidate_digest_ref="$(docker image inspect -f '{{index .RepoDigests 0}}' saltation/generator:rust-candidate-mac)"
docker image inspect "$candidate_digest_ref" --format '{{.Os}}/{{.Architecture}} {{.Id}}'
docker build --platform linux/arm64 --provenance=false -t saltation/bank:rust-generator-proof-mac bank
bank_digest_ref="$(docker image inspect -f '{{index .RepoDigests 0}}' saltation/bank:rust-generator-proof-mac)"
```

Run the Python and Rust scenario probes sequentially in task-owned projects with a unique `saltation-it-` name. Use a separate private evidence directory for each run. The integration script resets the synthetic schema before each probe, including when a task-owned project is reused. The scenario target uses the same fixed clock, generator seed, customer count and scenario quotas for both. The override runs the selected image as a non-root Compose service without generator CPU or memory limits. Both runs use the same Bank, Oracle and MongoDB configuration. The scenario verifier logs in at the final backfill clock, so use the integration default of zero maintenance minutes for this comparison.

```sh
SALTATION_IT_PROJECT=saltation-it-rust-gen-python-mac \
SALTATION_IT_GENERATOR_IMAGE=saltation/generator:python-reference-mac \
SALTATION_IT_BANK_IMAGE="$bank_digest_ref" \
SALTATION_CANDIDATE_EVIDENCE_DIR="$PWD/.evidence/benchmarks/rust-generator/mac/python" \
SALTATION_MAINTENANCE_MINUTES=0 scripts/dev/it-oracle.sh generator-scenarios

SALTATION_IT_PROJECT=saltation-it-rust-gen-candidate-mac \
SALTATION_IT_GENERATOR_IMAGE="$candidate_digest_ref" \
SALTATION_IT_BANK_IMAGE="$bank_digest_ref" \
SALTATION_CANDIDATE_EVIDENCE_DIR="$PWD/.evidence/benchmarks/rust-generator/mac/rust" \
SALTATION_MAINTENANCE_MINUTES=0 scripts/dev/it-oracle.sh generator-scenarios

python3 generator/tests/compare-scenarios.py \
  .evidence/benchmarks/rust-generator/mac/python \
  .evidence/benchmarks/rust-generator/mac/rust
```

Run `generator-bc`, `generator-cards`, `generator-behavior` and `generator-lifecycle` with the same Rust digest and distinct evidence directories. The integration script runs the existing independent Bank verifiers. The B/C and lifecycle fixtures use a proxy to stop the candidate after Bank commits a request and before the candidate receives its acknowledgement. The lifecycle fixture applies its shorter B/C dwell to the reserved fixture roster. Its schedule digest includes the resulting dispatch times.

Keep the verifier log and private evidence, including the image reference and ID, effective limits, container statistics, elapsed time and journal reconciliation. The stats files contain sampled CPU and memory observations. Use isolated loopback projects and keep environment files with generated credentials out of the evidence directory.

## OCI verification

Transfer the recorded image manifest and layers after the Mac mini checks pass. On OCI, pull the image by its recorded manifest digest from a private registry. If an image archive is used, verify that Docker retained the digest reference after loading it. The registry hostname can differ between hosts. The candidate script checks the local OCI reference against the Mac lifecycle evidence, runs the lifecycle proof on an isolated project, and compares the results.

```sh
generator/tests/oci-candidate.sh "$candidate_digest_ref" \
  /path/to/private/mac-lifecycle-evidence /path/to/private/oci-lifecycle-evidence
```

The candidate proof exercises representative backfill, cutover, live activity and a fenced restart. The default selection also requires an isolated 20,000-customer, nine-day backfill and a separate outbox pause and recovery proof using the same digest. Run `generator/tests/oci-default-qualification.sh` with `preflight`, `qualify` or `fault-outbox`, each with its own project and private evidence directory. Use `verify EVIDENCE_DIR` to repeat the evidence checks. Keep the 365-day backfill and 24-hour live run under N-4, N-7 and N-8 as the extended generator milestone.

## Checks

```sh
CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh lint
CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh test
SALTATION_TEST_MONGO_URI=mongodb://127.0.0.1:PORT \
  cargo test --jobs 1 --locked --manifest-path generator/Cargo.toml --test boundary_contracts -- --include-ignored
CARGO_BUILD_JOBS=1 python3 scripts/repo.py verify --change <id> --full
```
