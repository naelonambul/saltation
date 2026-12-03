# Implementation Plan

## Summary

Convert `bank/` into a four-package role-first Cargo workspace (`bank-common`, `bank-core`, `bank-service`, and root composition crate `bank`) so the Service/Core boundary is enforced at compile time rather than by runtime convention alone.

- `bank-service` depends only on `bank-common` and has zero compile-time dependency on `bank`, `bank-core`, `rdkafka`, `rdkafka-sys`, `mongodb`, `shared::ledger`, `outbox_relay`, migrations, or writable clock/rollover jobs.
- Root `bank` remains the single deployed binary (`SALTATION_ROLE=all|core|service`) and default workspace member owning all 29 existing integration test targets in `bank/tests/`, so `infra/compose/compose.yml`, `scripts/dev/it-oracle.sh`, `bank/migrations/`, and `contracts/` require no behavioral changes.
- Update `bank/Dockerfile`, `scripts/dev/rust-cache.py`, `scripts/dev/ci-rust.sh`, `scripts/dev/test_rust_cache*.py`, `scripts/dev/oracle-tune/*`, `scripts/ops/test_event_contracts.py`, and `checks.json` to operate cleanly across all four workspace members and gate the `bank-service` dependency graph in CI.

**Rejected alternative (design-it-twice):** Capability-first workspace (separate contract, Service adapter, and Core packages per capability) was rejected because it multiplies package boundaries and thin forwarding layers without strengthening the required Service/Core role boundary.

## Files and components that change

- `spec.md`: Update the **Bank server layout** section under Architecture and design with the four-crate workspace layout, dependency direction, unreachable internals, and feature placement rules.
- `bank/Cargo.toml`, `bank/Cargo.lock`: Configure workspace (`members = ["crates/*"]`, `default-members = ["."]`, resolver 3, `[workspace.lints]` with `unsafe_code = "forbid"` and Clippy `all = "deny"`) and root composition crate `bank`.
- `bank/crates/common/**`: New `bank-common` crate owning role-neutral DB pool/session/values/`sql_stmt!`, request context, telemetry, shared API/auth/limit types, readonly clock primitives, and typed Core RPC wire/operation trait contracts.
- `bank/crates/core/**`: New `bank-core` crate (`-> bank-common`) owning Core RPC router, in-process Core operations implementation, Core feature slices (`accounts`, `atm`, `cards`, `deposits`, `inbound`, `loans`, `payees`, `transfers`, `daily_close`, `accounts_lifecycle`, plus auth/atm/installment/savings rollover jobs), `shared::ledger`, `outbox_relay` (`rdkafka`, `mongodb`), migrations, and writable `Clock` + rollover registry.
- `bank/crates/service/**`: New `bank-service` crate (`-> bank-common`) owning public HTTP router, ingress middleware, Service feature handlers/SQL, outbound HTTP `CoreClient`, and `product_movement` orchestration using the injected typed Core operations handle.
- `bank/src/**`, `bank/tests/**`: Slim root `bank` (`main.rs`, `app.rs`, `lib.rs`) to composition and test-facing facade; keep all 29 named integration targets intact and update imports/relative paths as needed.
- `bank/Dockerfile`: Clean all workspace members (not only `bank`) under the locked BuildKit cache mount and build `cargo build --release --locked -p bank --bin bank`.
- `scripts/dev/rust-cache.py`, `scripts/dev/test_rust_cache.py`, `scripts/dev/test_rust_cache_image.py`: Derive local workspace member package names from `cargo metadata --locked --no-deps --format-version 1` on cache invalidation and clean all members; add member-only edit freshness witnesses for both `rust-cache.py` and BuildKit `Dockerfile`.
- `scripts/dev/ci-rust.sh`: Run workspace-wide `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo test --workspace --locked --lib --bins`, and enforce the `bank-service` `cargo tree` boundary gate.
- `scripts/dev/oracle-tune/capture.py`, `scripts/dev/oracle-tune/tooling.sh`, `scripts/ops/test_event_contracts.py`, `checks.json`: Extend source/SQL discovery and check routing from `bank/src/**` to include `bank/crates/**`.

## Order of work

1. **Establish four-member workspace skeleton**
   - Files: `bank/Cargo.toml`, `bank/Cargo.lock`, `bank/crates/{common,core,service}/Cargo.toml`, `bank/crates/{common,core,service}/src/lib.rs`.
   - Action: Configure `[workspace]` (`members = ["crates/*"]`, `default-members = ["."]`, resolver 3, `[workspace.lints]` with `unsafe_code = "forbid"` and Clippy deny inherited in all 4 manifests via `[lints] workspace = true`), add stub member crates, and update `bank/Cargo.lock` without changing pinned external crate versions.
   - Proof: `cargo metadata --locked --no-deps --format-version 1` inside `saltation/bank-dev:local` reports all 4 workspace members and the exact same set of 29 named integration test targets in `bank` as HEAD `a9fc13c`.

2. **Extract `bank-common` mechanisms and typed Core operation contracts**
   - Files: `bank/crates/common/**`, `bank/src/**`, `bank/Cargo.toml`, `bank/Cargo.lock`.
   - Action: Move role-neutral shared modules (`db` pool/session/values/`sql_stmt!`, `api`, `auth`, `context`, `limits`, `outcome`, `telemetry`, readonly `clock` primitives) and Core RPC wire DTOs + typed `CoreOps` trait into `bank-common`; fix macro expansion and `include_str!` paths.
   - Proof: `cargo check --locked -p bank-common && cargo check --locked -p bank --all-targets`.

3. **Extract `bank-core` ownership**
   - Files: `bank/crates/core/**`, `bank/src/**`, `bank/Cargo.toml`, `bank/Cargo.lock`.
   - Action: Move `ledger`, `outbox`, `outbox_relay` (`rdkafka`, `mongodb`), migrations orchestration (`bank/migrations/` path preserved), writable `Clock`/rollover registry/jobs (including `AuthSessionExpiryJob`, `AtmSessionExpiryJob`, `MaturityJob`, `InstallmentOverdueJob`, `SavingsMissedJob`, `accounts_lifecycle`, `daily_close`), Core feature slices, and Core RPC handlers + in-process `CoreOps` implementation into `bank-core`. Keep handler auth and movement idempotency unit tests with their owners.
   - Proof: `cargo test --locked -p bank-core --lib` passes.

4. **Extract `bank-service` and wire root `bank` composition**
   - Files: `bank/crates/service/**`, `bank/src/{app,lib,main}.rs`, `bank/tests/**`, `bank/Cargo.toml`, `bank/Cargo.lock`.
   - Action: Move public router, ingress middleware, Service feature slices, outbound HTTP `CoreClient`, and `product_movement` orchestration into `bank-service` depending strictly on `bank-common` (accepting a required typed `CoreOps` handle — no direct Core fallback). Wire `Role::All` (in-process `bank-core` sharing the same `Clock`/barrier), `Role::Core`, and `Role::Service` (HTTP `CoreClient`) in root `bank`; update `bank/tests/**` imports where needed.
   - Proof: `cargo test --locked -p bank --tests --no-run` succeeds, AND `cargo tree --locked -p bank-service --all-features --target all -e normal,build --prefix none --format '{p}'` succeeds and contains none of `bank`, `bank-core`, `rdkafka`, `rdkafka-sys`, or `mongodb`.

5. **Update Docker, cache wrapper, CI scripts, SQL/event discovery, and `checks.json`**
   - Files: `bank/Dockerfile`, `scripts/dev/rust-cache.py`, `scripts/dev/test_rust_cache.py`, `scripts/dev/test_rust_cache_image.py`, `scripts/dev/ci-rust.sh`, `scripts/dev/oracle-tune/capture.py`, `scripts/dev/oracle-tune/tooling.sh`, `scripts/ops/test_event_contracts.py`, `checks.json`.
   - Action: Clean all workspace members in `bank/Dockerfile` and `scripts/dev/rust-cache.py` (derived from `cargo metadata --locked --no-deps --format-version 1`), add member-only edit witnesses in `test_rust_cache.py` and `test_rust_cache_image.py`, run workspace fmt/clippy/test + the `bank-service` `cargo tree` gate in `scripts/dev/ci-rust.sh`, and extend source/SQL discovery and `checks.json` paths to cover `bank/crates/**`.
   - Proof: `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy && scripts/dev/ci-rust.sh test && python3 -m unittest scripts/ops/test_event_contracts.py -v` passes.

6. **Apply accepted `spec.md`, prove full runtime parity, and review**
   - Files: `spec.md`, `changes/bank-role-workspace/review.md`.
   - Action: Replace root `spec.md` with the approved `changes/bank-role-workspace/spec.md`, commit clean implementation, run `python3 scripts/repo.py status --change bank-role-workspace`, `python3 scripts/oracle_pr_route.py --local-change bank-role-workspace`, and `python3 scripts/repo.py verify --change bank-role-workspace --full` (including combined-mode and independent split-Core HTTP tests); run independent read-only review against `REVIEW.md`, commit `review.md`, and re-verify the final HEAD.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`, `blocked`, or `not-run` checks and `repo.py status` clean.

## Expected byproducts and cleanup

- **Local Cargo target volume (`saltation-cargo-target-guarded-v1`)**: Workspace layout change triggers one clean/re-prime of local member artifacts while preserving cached external crates. Retain volume.
- **Temporary Docker witness images (`saltation/cache-witness:*`)**: Created and deleted automatically by `test_rust_cache_image.py`.
- **Verification evidence (`.evidence/<run>/evidence.json`)**: Git-ignored local proof; retain.

## Tests and proof

- `cargo metadata --locked --no-deps --format-version 1` (4 workspace members + exact 29 named integration targets)
- `cargo tree --locked -p bank-service --all-features --target all -e normal,build --prefix none --format '{p}'` (zero `bank`, `bank-core`, `rdkafka`, `rdkafka-sys`, `mongodb`)
- `scripts/dev/ci-rust.sh fmt && scripts/dev/ci-rust.sh clippy && scripts/dev/ci-rust.sh test`
- `python3 -m unittest scripts/ops/test_event_contracts.py -v`
- `python3 scripts/repo.py status --change bank-role-workspace`
- `python3 scripts/oracle_pr_route.py --local-change bank-role-workspace`
- `python3 scripts/repo.py verify --change bank-role-workspace --full`

## Risks and mitigations

- **Risk: `Role::All` test passes via a hidden local Core fallback while `Role::Service` over HTTP behaves differently.**
  - *Mitigation*: Remove nullable `core_client` fallback entirely; `bank-service` takes a required `CoreOps` handle, and `mydata_tier1` / `mydata_tier2` exercise both injected local Core and independently started HTTP Core.
- **Risk: `Role::All` initializes two separate `Clock` instances, breaking rollover barrier concurrency.**
  - *Mitigation*: Construct one `Clock` in root `bank` and inject its read handle from the same `Clock`/barrier into `bank-service`.
- **Risk: Member-only edits go stale under BuildKit or `rust-cache.py` old-timestamp checkouts.**
  - *Mitigation*: Clean every `workspace_members` package in both `bank/Dockerfile` and `rust-cache.py`, proven by new member-only A->B->A witnesses in `test_rust_cache.py` and `test_rust_cache_image.py`.
- **Risk: `comment-ratchet` or `#![forbid(unsafe_code)]` regression across newly created crates.**
  - *Mitigation*: Inherit `[workspace.lints]` in all 4 manifests, add zero new comments in `.rs`/`.py` files, and verify with `repo.py verify --full`.

## Rollback or recovery

- Revert the squash commit (or open a follow-up `architecture` change restoring the single-crate `bank/` layout and previous `spec.md` section). No Oracle schema migration or persistent volume format changes are introduced.

## Open questions

None.
