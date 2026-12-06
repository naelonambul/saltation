# Implementation Plan

## Summary
Structurally foundational cleanup PR #1 for the Classic-only MLOps architecture:
1. **Fix `saltation-ids` CI gap and duplicate check**: run `cargo test --locked -p saltation-ids --test bundle` in `scripts/dev/ci-rust.sh` and remove the unreachable duplicate probability range check in `bank/crates/saltation-ids/src/onnx.rs`.
2. **Retire optional parallel Rust platform (Iggy / RustFS / Lakekeeper / Sail)**: remove the 11 dedicated files and their active references in `bank/`, `infra/compose/`, `scripts/ops/`, `checks.json`, `ml/tests/`, `pipelines/tests/`, and operator guides (`infra/lab/README.md`, `docs/dev-host.md`, `docs/oci-classic-rollout.md`) while keeping the canonical Classic path (`Oracle -> Kafka -> Spark/YARN -> Iceberg/HDFS -> ML/ONNX + Snort/Alloy`) and Mongo-only fallback intact.

## Files and components that change
- **Deleted (11 files)**:
  - `bank/crates/core/src/features/outbox_relay/iggy.rs`
  - `infra/compose/rust-platform.yml`
  - `infra/iggy-connect/{Dockerfile,config.toml,patches/iceberg-sink-raw-bronze.patch,sinks/iceberg.toml}`
  - `infra/lab/ansible/{iggy.yml,lakehouse.yml,sail.yml}`
  - `scripts/ops/{bootstrap_lakehouse.py,test_bootstrap_lakehouse.py}`
- **Modified (19 files)**:
  - Rust & CI: `scripts/dev/ci-rust.sh`, `bank/crates/saltation-ids/src/onnx.rs`, `bank/crates/core/src/features/outbox_relay/mod.rs`, `bank/src/main.rs`, `bank/tests/outbox.rs`, `bank/tests/listeners.rs`
  - Compose & budget/checks: `infra/compose/compose.yml`, `infra/compose/.env.example`, `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`, `checks.json`, `scripts/dev/it-classic-transfer.sh`, `generator/tests/oci-default-qualification.sh`
  - Python tests & operator docs: `ml/tests/test_ids_baseline.py`, `ml/tests/test_smoke.py`, `pipelines/tests/test_smoke.py`, `infra/lab/README.md`, `docs/dev-host.md`, `docs/oci-classic-rollout.md`

## Order of work
1. Add `saltation-ids --test bundle` to `scripts/dev/ci-rust.sh` and remove duplicate check in `onnx.rs`.
2. Delete the 11 dedicated Rust-platform files and simplify `outbox_relay/mod.rs` and `bank/src/main.rs` to Mongo-only + Mongo+Kafka.
3. Update Compose env/overlays, `check_compose_budget.py`, `test_compose_budget.py`, `checks.json`, affected tests, and active operator docs.
4. Run policy, comment-ratchet, lint, Compose budget, and Rust CI checks before merge.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Local feature branch `chore/retire-rust-platform-and-fix-ids-ci` | repo owner | Until PR merge | Delete after squash merge to `main` | Low (merged in Git history) |

## Tests and proof
- `python3 scripts/repo.py lint` (`text-policy: PASS`, 0 broken links)
- `python3 scripts/ops/check_policy_rules.py` & `python3 -m unittest scripts/ops/test_policy_rules.py`
- `python3 scripts/ops/check_new_comments.py`
- `python3 -m unittest scripts/ops/test_compose_budget.py` (23 tests)
- `python3 scripts/ops/check_compose_budget.py static --classic` (all 15 phases)
- GitHub CI `rust` job (`ci-rust.sh fmt`, `clippy`, `test` including `saltation-ids --test bundle`) and `python`/`oracle` jobs on PR

## Risks and mitigations
- **Risk**: Accidentally breaking Mongo-only outbox relay mode or Kafka outage recovery tests.
  - **Mitigation**: Preserve explicit `outbox_relay::run` (Mongo-only) and `outbox_relay::run_with_kafka` paths plus `bank/tests/outbox.rs` Kafka outage/recovery tests.
- **Risk**: Stale links in active docs failing `repo.py lint`.
  - **Mitigation**: Cleanly remove retired optional-tier sections from `infra/lab/README.md`, `docs/dev-host.md`, and `docs/oci-classic-rollout.md`; verified `repo.py lint` passes.

## Rollback or recovery
All deleted files remain intact at base commit `98ab4df6007b923cd5e2353abedbe358c1e186b0` and can be restored with `git revert`.

## Open questions
None.
