# Implementation Plan

## Summary

Close the `generator-mydata` scale, resume-safety, traffic-truth, secret-hygiene, and documentation defects from the dual Pro audit (`B-01`, `I-01`, `F5`/`I-02`/`I-07`, `I-04`, `I-06`/`N-04`), following all four owner-approved decisions:
1. **B-01 — Normalized MongoDB journal (`MyDataJournal`):**
   - Keep `truth.runs` as a bounded manifest; store actors, logical operations, and dispatch attempts in separate collections with unique compound keys and claim-generation fencing. Stream actors without whole-run document rewrites, keeping every document strictly below MongoDB's 16 MiB BSON ceiling at 20,000-customer scale.
   - Reject legacy single-document MyData journals with a clear diagnostic (no silent restart or migration).
2. **I-01 — Strict resume identity binding:**
   - Bind the manifest to journal schema version, workload/build identity, inputs, ordered actor-plan digest, and operation-plan digest; fail closed before dispatch on mismatch.
3. **F5 / I-02 / I-07 — Reauthentication separation, honest counters, and complete traffic oracle:**
   - Persist and pre-label a fresh `request_id` for every new login (never reuse a completed login `request_id` against non-idempotent `/login`); retain uncertain login attempts on crash and allow a fresh labeled login.
   - Separate summary accounting into logical operations (`operations_completed`), confirmed attempts (`attempts_confirmed`), uncertain attempts (`attempts_uncertain`), and unique label keys (`labels_written`).
   - Remove replay-draining in `generator/tests/mydata_driver.rs` so the test asserts uniqueness and pre-dispatch labeling over the complete captured traffic stream.
4. **I-04 — Secret-free MyData journal:**
   - Store customer/actor references only (no passwords or phone numbers in journal records); load credentials from `truth.roster` at execution and apply shared recursive secret-field validation (`check_safe`).
5. **I-06 / N-04 — Accurate CLI & architecture documentation:**
   - Remove nonexistent `generator-mydata --resume` and wrong `truth.stage6_leases` references from `README.md`, `README.ko.md`, and `generator/README.md`; update `spec.md:233` to the split crate paths.

## Files and components that change

- `spec.md`, `README.md`, `README.ko.md`, `generator/README.md`
- `generator/src/shared/truth/**` (new `MyDataJournal` + shared secret validation helper)
- `generator/src/features/mydata.rs` (and `generator/src/app/` if needed)
- `generator/tests/mydata_driver.rs` (and scale/compatibility/secret/CLI tests)

## Order of work

1. Extract shared recursive secret validation and build normalized `MyDataJournal` under `generator/src/shared/truth/` with claim-generation fencing and bounded per-actor/operation/attempt documents.
2. Migrate `generator/src/features/mydata.rs` to `MyDataJournal`, strict digest/version checks, roster-only credential resolution, fresh pre-labeled reauthentication, and honest attempt/operation/label counters.
3. Update `generator/tests/mydata_driver.rs` (remove `drain()`, add distinct tokens per login, add 20,000-actor BSON size proof, compatibility rejection, legacy-journal rejection, stale-writer rejection, and secret-sentinel assertions).
4. Fix `README.md`, `README.ko.md`, `generator/README.md`, and `spec.md:233`.
5. Run generator Rust lint/tests, policy checks, and full repo verification.

## Expected byproducts and cleanup

None expected.

## Tests and proof

- `CARGO_BUILD_JOBS=1 cargo fmt --manifest-path generator/Cargo.toml --all --check`
- `CARGO_BUILD_JOBS=1 cargo clippy --manifest-path generator/Cargo.toml --all-targets --locked -- -D warnings`
- `CARGO_BUILD_JOBS=1 cargo test --manifest-path generator/Cargo.toml --locked`
- `python3 scripts/ops/check_policy_rules.py`
- `python3 scripts/repo.py status --change mydata-generator-journal-and-docs`
- `python3 scripts/oracle_pr_route.py --local-change mydata-generator-journal-and-docs`
- `python3 scripts/repo.py verify --change mydata-generator-journal-and-docs --full`

## Risks and mitigations

- **In-memory test harness divergence from real MongoDB:** Mitigated by keeping the `MyDataStore` trait faithful to MongoDB unique indexes and claim-generation filters, plus verifying full `oracle-integration` including `generator-bc` / `mydata` checks.
- **Unintended impact on Stage 6 or fixture recovery:** Mitigated by introducing a dedicated `MyDataJournal` rather than mutating existing `RecoveryJournal` consumers.

## Rollback or recovery

Revert the branch or merge commit cleanly; no Oracle migration is introduced.

## Open questions

None (all four policy decisions were explicitly confirmed by the owner).
