# Review Record — `bank-role-workspace`

- **Reviewed implementation commit**: `0372062` (building on `be03bbc`, `e75e7ea`, `22b0e0b`, `35a555e`, `8055b1a`, `bced5b7`; base `a9fc13c`)
- **Reviewers**: Coordinator self-check + 2 independent read-only review passes (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, `changes/bank-role-workspace/spec.md`, and `changes/bank-role-workspace/plan.md`.
- **Implementation verification evidence**:
  - Initial full implementation `8055b1a`: `.evidence/20261203T213544258808Z/evidence.json` (`repo.py verify --change bank-role-workspace --full`, 26/26 passed, 0 failed/blocked/not-run).
  - Post-review commits `bced5b7` and `0372062`: `scripts/dev/ci-rust.sh fmt && clippy && test` (115/115 workspace unit tests, 13/13 `test_rust_cache.py`, BuildKit 2-member `A -> B -> A` witness, `bank-service` `cargo tree` boundary gate, 0 symlinks).
  - Final PR head verification (`review.md` included): reported separately in the PR after committing this record.

## Findings and Disposition

1. **Important (Pass 1): Writable clock operations (`init`, `advance`, `set`, `go_live`) and `Registry::roll_date` were exposed in `bank-common` / `bank-service`.**
   - *Disposition*: Fixed in `bced5b7` — split read/barrier-only `ReadClock` in `bank-common` from writable `Clock` + writable clock SQL + `rollover` execution in `bank-core`. `bank-service` holds only `ReadClock` and cannot construct writable clocks or run rollover at compile time; `Role::All` shares the same `Arc`-backed cache and barrier. Confirmed resolved in Pass 2.
2. **Important (Pass 1): Root `AppState::service_state` silently fell back to `LocalCoreOps` when `core_client` was `None`.**
   - *Disposition*: Fixed in `bced5b7` — replaced `Option<CoreClient>` with explicit `CoreTarget::Local` / `CoreTarget::Remote(CoreClient)` across `bank/src/app.rs`, `bank/src/main.rs`, and integration test fixtures. Confirmed resolved in Pass 2.
3. **Important (Pass 2): `ReadClock::enter()` in `Role::All` returned `Busy` immediately on overdue live rollover without invoking Core `catch_up()`.**
   - *Disposition*: Fixed in `0372062` — added a `LiveCatchUp` hook trait in `bank-common` attached only by `bank-core`'s `Clock::read_clock()` (none in `ReadClock::init_readonly()`), restoring Core-assisted live rollover catch-up in `Role::All` without exposing writable clock APIs to `bank-service` and without creating `Arc` cycles. Re-verified via `scripts/dev/ci-rust.sh fmt && clippy && test`.

## Review Passes Summary

- **Correctness and regressions**: Pass. `bank-service` has zero compile-time dependency on `bank`, `bank-core`, `rdkafka`, `rdkafka-sys`, `mongodb`, `shared::ledger`, `outbox_relay`, migrations, or writable clock/rollover execution; `Role::All` shares one `Clock`/barrier with Core-assisted live catch-up; `CoreTarget` is explicit everywhere; all 29 named integration test targets are preserved.
- **Artifact compliance**: Pass. Root `spec.md` matches approved `changes/bank-role-workspace/spec.md` byte for byte; all paths are inside `write_scope`; zero symlinks under `bank/`; zero new code comments (`comment-ratchet` passed); all 4 manifests inherit `[lints] workspace = true` (`unsafe_code = "forbid"`).
- **Security, privacy, and safety**: Pass. No secrets, no unsafe code, no Oracle Database performance metrics disclosed.
- **Verification quality**: Pass. Workspace fmt/clippy/unit tests, `bank-service` `cargo tree` gate, member-only `rust-cache.py` & BuildKit `A -> B -> A` witnesses, `test_event_contracts.py` (25/25), and full `repo.py verify --full` (`oracle-integration` `all-with-browser-dates`) verified.
- **Maintainability**: Pass. Clean four-crate role-first layout with one-way dependencies and single-source-of-truth Core contracts.

## Conclusion

All Pass 1 and Pass 2 findings are resolved and verified. Ready for final HEAD verification, pull request creation (subject to owner push approval), and CI confirmation.
