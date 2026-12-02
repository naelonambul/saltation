# Plan — Unify Generator onto Rust (`unify-rust-generator`)

## Summary

Retire the duplicate Python generator (`generator/saltation_gen/`, `generator/pyproject.toml`, `generator/uv.lock`, Python-only generator tests, and `scripts/dev/ci-py.sh`) and make the qualified Rust `saltation-gen` crate (`generator/src/`) the single generator implementation across Base Compose, Mac mini IT, CI, OCI ARM64, and the VMware lab.

## Files and Components

- **Container & Build (`generator/Dockerfile`, `generator/Dockerfile.rust`, `scripts/dev/ci-generator.sh`)**
  - Replace `generator/Dockerfile` with the Rust multi-stage build from `generator/Dockerfile.rust` (`USER 10001:10001`, `ENTRYPOINT ["saltation-gen"]`) and remove `generator/Dockerfile.rust`.
  - Update `scripts/dev/ci-generator.sh` to build `generator/Dockerfile`.
- **Retire Python Generator (`generator/saltation_gen/**`, `generator/pyproject.toml`, `generator/uv.lock`, `generator/tests/test_*.py`, `generator/tests/*_harness.py`, `scripts/dev/ci-py.sh`)**
  - Delete the duplicate Python generator package, lockfile, Python-only unit tests, old in-container Python harnesses (`bc_harness.py`, `cards_harness.py`, `behavior_harness.py`, `stage6_lifecycle_harness.py`), and `scripts/dev/ci-py.sh`.
  - Retain all Rust generator tests (`generator/tests/*.rs`, `generator/tests/boundaries/**`, `generator/tests/fixtures/python_reference.json`), external candidate/proof harness (`generator/tests/candidate-*.sh`, `generator/tests/candidate_harness/**`), and OCI scripts (`generator/tests/oci-*.sh`, `generator/tests/default_qualification/**`).
- **Integration Test Harness (`scripts/dev/it-oracle.sh`, `generator/tests/candidate_harness/proof.py`)**
  - Route `generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios`, and `generator-lifecycle` to always use the Rust generator image (`saltation/generator:local` by default, or `$SALTATION_IT_GENERATOR_IMAGE` when testing a digest-pinned candidate) via `candidate_fixture` / direct `saltation-gen` invocation, removing all `--entrypoint python generator` calls and `from saltation_gen.client.bank import new_ulid` snippets.
- **CI Gates (`checks.json`)**
  - Remove `py-lint` and `py-test` (which only checked `generator/saltation_gen/`).
  - Re-point `gates.boundaries` from `"py-lint"` to `"pipelines-lint"` (which runs `lint-imports` on `pipelines/`), keeping all 7 required gates intact without touching `.github/workflows/repository.yml`.
- **Lab & Documentation (`infra/lab/ansible/site.yml`, `infra/lab/ansible/wire-and-smoke.yml`, `infra/lab/README.md`, `generator/README.md`, `README.md`, `README.ko.md`, `docs/dev-host.md`, `docs/agent-testing.md`, `spec.md`)**
  - Update VMware lab Ansible playbooks to build and install Rust `/usr/local/bin/saltation-gen` instead of syncing a Python venv.
  - Update README/docs/spec references from `generator/saltation_gen/` and `ci-py.sh` to the single Rust generator (`generator/src/` and `ci-generator.sh`).

## Order of Work

1. **Unit 1 (Coordinator / Astra Low) — Dockerfile, Python retirement, `checks.json`, `ci-generator.sh`**
   - Replace `generator/Dockerfile`, remove `generator/Dockerfile.rust`, delete Python generator files and `scripts/dev/ci-py.sh`, update `checks.json` and `scripts/dev/ci-generator.sh`.
   - Proof: `CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh lint && CARGO_BUILD_JOBS=1 scripts/dev/ci-generator.sh test`.
2. **Unit 2 (Astra Low) — `scripts/dev/it-oracle.sh` & `candidate_harness` default-image support**
   - Make `generator_bc`, `generator_cards`, `generator_behavior`, and `generator_stage6` work cleanly with the default Rust `saltation/generator:local` image (without `--entrypoint python`), while keeping `SALTATION_IT_GENERATOR_IMAGE` candidate mode working.
   - Proof: `CARGO_BUILD_JOBS=1 scripts/dev/it-oracle.sh generator-bc` and `generator-scenarios`.
3. **Unit 3 (Coordinator) — Lab playbooks, docs, `spec.md`, Astra Low review & full verification**
   - Update `infra/lab/**`, `README.md`, `README.ko.md`, `generator/README.md`, `docs/dev-host.md`, `docs/agent-testing.md`, and apply `spec.md`.
   - Run Astra Low independent read-only review (`changes/unify-rust-generator/review.md`) and `CARGO_BUILD_JOBS=1 python3 scripts/repo.py verify --change unify-rust-generator --full`.

## Key Risks and Mitigations

- **`candidate_harness/proof.py` env assumptions**: `proof.py` currently expects `SALTATION_IT_GENERATOR_IMAGE` or `compose` to resolve the `generator` service. Verify and allow `proof.py` to use `saltation/generator:local` seamlessly when `SALTATION_IT_GENERATOR_IMAGE` is unset.
- **`oracle-integration` & `e2e` targets**: `e2e` already invokes `generator` via its default entrypoint (`saltation-gen`), so switching `generator/Dockerfile` to Rust works natively; full `repo.py verify --full` proves `e2e`, `generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios`, and `generator-lifecycle` end to end.
- **No `.github/workflows/**` edits**: Group `python` in `checks.json` still runs `loadtest-*`, `pipelines-*`, and `ml-*`, so `.github/workflows/repository.yml` continues working untouched.
- **Rollback**: Isolated on `change/unify-rust-generator` until merged.

## Expected Byproducts and Cleanup

- **Worktree & branch**: `/Users/ckh/repos/saltation-unify-rust-generator` (`change/unify-rust-generator`), retained until PR merge and owner cleanup confirmation.
- **Verification evidence**: `.evidence/<timestamp>/evidence.json` inside the worktree (gitignored).
- **Local Docker image**: `saltation/generator:local` rebuilt from the unified Rust `generator/Dockerfile`.
