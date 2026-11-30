# Rust generator candidate

The Rust generator exposes the Python generator's commands and uses the same Bank HTTP contracts and MongoDB truth collections. The Compose and VMware defaults use the Python image. Start a Rust run in a fresh synthetic fixture and use the candidate for every restart of that run.

## Mac mini comparison

From the repository root, build the two ARM64 images. The frozen Python reference revision is `0a4bdf195e88f00976673856e7c39dc99de701af`. Check the Python package, lock and Dockerfile against that revision before building it from the candidate checkout.

```sh
git diff --exit-code 0a4bdf195e88f00976673856e7c39dc99de701af -- \
  generator/saltation_gen generator/pyproject.toml generator/uv.lock generator/Dockerfile
docker build --platform linux/arm64 -t saltation/generator:python-reference-mac generator
docker build --platform linux/arm64 --provenance=false -f generator/Dockerfile.rust \
  -t saltation/generator:rust-candidate-mac generator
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

The proof exercises representative backfill, cutover, live activity and a fenced restart. The full 365-day backfill and 24-hour live run under N-4, N-7 and N-8 are required for any future delivery change.

## Checks

```sh
scripts/dev/ci-generator.sh lint
scripts/dev/ci-generator.sh test
SALTATION_TEST_MONGO_URI=mongodb://127.0.0.1:PORT \
  cargo test --locked --manifest-path generator/Cargo.toml --test boundary_contracts -- --include-ignored
python3 scripts/repo.py verify --change rust-generator --full
```
