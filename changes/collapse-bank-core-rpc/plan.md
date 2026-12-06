# Implementation Plan

## Summary
Retire the internal `bank` <-> `bank-core` HTTP RPC transport and deploy a single combined `bank` process (`Option B` Modular Monolith, net -3,615 lines), while preserving the five-package Cargo workspace (`bank`, `bank-common`, `bank-core`, `bank-service`, `saltation-ids`), typed in-process `CoreOps` / `LocalCoreOps`, and CI-enforced `bank-service` dependency isolation.

## Files and components that change
- **Rust `bank/`**:
  - Deleted: `bank/crates/service/src/core_rpc.rs`, `bank/crates/common/src/core_rpc/{failure.rs,routes.rs}`, `bank/src/core_rpc/mod.rs`.
  - Simplified: `bank/src/{main.rs,app.rs,lib.rs}`, `bank/crates/core/src/{core_rpc/mod.rs,local.rs}`, `bank/crates/common/src/core_rpc/{mod.rs,movements.rs,ops.rs}`, `bank/crates/common/src/shared/{clock/mod.rs,db/mod.rs}`, `bank/crates/service/src/{app.rs,lib.rs,shared/outcome/mod.rs,shared/product_movement.rs}`.
  - Tests: `bank/tests/{accounts.rs,backfill.rs,common/mod.rs,driver_bench.rs,listeners.rs,mydata_tier1.rs,mydata_tier2.rs,transfers.rs}` and added `bank/tests/common/core_ops.rs` to preserve local post-commit recovery, idempotency, and authorization assertions.
- **Compose, Observability, and Scripts**:
  - `infra/compose/{compose.yml,classic-limits.yml,classic-bank.yml,.env.example}`: remove `bank-core` and `core_rpc` network; pool `bank` limits (`1.30 vCPU / 1024m` default, `1.10 vCPU / 1024m` Classic); keep Snort `network_mode: "service:bank"`.
  - `infra/observability/{alloy/config.alloy,alloy/config.security.alloy,prometheus/prometheus.yml,prometheus/alerts.yml,grafana/dashboards/bank.json}`: consolidate scrape/log targets into `bank`, adjust bank RSS alert threshold to `768 MiB` for the pooled `1024 MiB` limit.
  - `scripts/ops/{check_compose_budget.py,test_compose_budget.py,test_retention.py}`, `scripts/dev/{check-classic-compose.sh,it-oracle.sh}`, `generator/tests/oci-default-qualification.sh`.

## Order of work
1. Remove internal HTTP RPC client/server/wire/role-split code while retaining `CoreOps`, `LocalCoreOps`, `movements`, and crate boundaries.
2. Migrate split-role financial recovery and authorization tests to local in-process router tests (`bank/tests/common/core_ops.rs`).
3. Consolidate Compose overlays, observability targets/alerts, and budget/integration scripts onto the single `bank` service.
4. Verify fmt, clippy, unit tests, policy/comment/lint checks, and full GitHub CI (`rust`, `oracle`, `python`, `web`, `control-plane-tests`).

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Local feature branch `refactor/collapse-bank-core-rpc` | repo owner | Until PR merge | Delete after squash merge to `main` | Low (merged in Git history) |

## Tests and proof
- `cargo fmt --check`, `cargo clippy --offline --locked --workspace --all-targets -- -D warnings`, `cargo test --offline --locked -p saltation-ids --test bundle` (5/5 PASS)
- `bank-service` Cargo dependency boundary check (PASS)
- `python3 -m unittest scripts/ops/test_compose_budget.py scripts/ops/test_policy_rules.py scripts/ops/test_retention.py` (45/45 PASS)
- `python3 scripts/ops/check_compose_budget.py static --classic`, `check_policy_rules.py`, `check_new_comments.py`, `repo.py lint` (PASS)
- Full GitHub CI including self-hosted `oracle` integration suite on PR

## Risks and mitigations
- **Risk**: Losing post-commit idempotency or authorization coverage when deleting remote-proxy tests.
  - **Mitigation**: Migrated post-commit recovery, replay, and authorization assertions to `bank/tests/common/core_ops.rs` against a real local `LocalCoreOps` movement commit.
- **Risk**: VMware systemd playbook `infra/lab/ansible/wire-and-smoke.yml` still expects `saltation-bank-core.service`.
  - **Mitigation**: Explicitly scoped out of this OCI Compose PR; can be updated separately if VMware lab is revived.

## Rollback or recovery
Single squash-merged PR on `main` @ `5cb8bf8`; revertible cleanly via `git revert`.

## Open questions
None.
