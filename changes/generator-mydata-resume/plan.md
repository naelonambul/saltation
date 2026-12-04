# Implementation Plan

## Summary

Make `saltation-gen generator-mydata` durably resumable across crashes and restarts using the existing `generator/src/shared/truth/recovery.rs` `RecoveryJournal` (`kind = "generator-mydata"`), replacing the current insert-only `start_run` and unpersisted per-call ULID generation.

On crash or interruption at either the **label-before-send** (`planned`) or **response-before-progress** (`sent`) boundary, resuming with `--recover-exited-owner <OWNER>` (or cleanly resuming an already-released run) preserves the exact originally planned actor roster & M2 two-customer pairing, `request_id`s, semantic `idempotency_key`s, and F-34 `truth.labels` / Bank observation consistency with zero duplicate labels or lost steps.

## Files and components that change

- `generator/src/app/cli.rs`: Add `--recover-exited-owner <OWNER>` to `Command::GeneratorMydata` (matching `GeneratorBc`, `GeneratorCards`, `GeneratorBehavior`, and `Stage6`).
- `generator/src/app/run.rs`: Forward `recover_exited_owner.as_deref()` into `features::mydata::run_with_recovery` (while keeping `mydata::run` convenience wrapper compatible).
- `generator/src/features/mydata.rs`:
  - Replace insert-only `start_run`/`finish_run` with `RecoveryJournal::with_kind(truth, run_id, owner, "generator-mydata")`, exclusive `claim(inputs, recover_exited_owner)` (validating `{command, normal_count, fraud_cycles}`), idempotent return of stored `summary` when `completed == true`, and guaranteed `release()` on normal completion or error.
  - Persist the selected demand-customer roster plan (including exact M2 two-customer pairing order) on first claim so restarts preserve identical actor assignments even if additional customers are seeded later.
  - Persist each actor step deterministically under `operations.<step_key>` (`prepare` with planned `request_id` and `idempotency_key` -> `ensure_labels` before HTTP -> `transition("planned", "sent")` -> HTTP send -> `save_progress` with returned resource handles such as `contract_no`, `policy_no`, `opened_at`, `plan_no`, `inv_account_no`, `pension_no` -> `transition("sent", "done")`).
  - On resume: skip `done` steps reusing saved handles; execute `planned` steps with persisted IDs; replay `sent` steps with persisted `request_id` + `idempotency_key` to reconcile Bank's idempotent response and continue remaining dependent steps.
- `generator/tests/mydata_driver.rs`:
  - Add fault-injection and recovery tests covering:
    1. Label-before-send (`planned`) crash + resume via `recover_exited_owner` (verifies exact original `request_id`, `idempotency_key`, M2 2-customer pairing, and exact label/request counts).
    2. Response-before-progress (`sent`, HTTP already committed on mock Bank) crash + resume via `recover_exited_owner` (verifies idempotent replay recovers resource IDs, completes dependent steps, preserves M2 pairing, and writes zero duplicate labels).
    3. Active-owner conflict & mismatched-inputs fencing (rejects concurrent claim or altered `normal_count`/`fraud_cycles`).
    4. Idempotent re-run of an already-completed `run_id` (returns stored summary with zero extra HTTP requests or labels).
    5. CLI parsing for `--recover-exited-owner`.

## Order of work

1. **Wire `RecoveryJournal` resumability into `generator-mydata` and CLI**
   - Files: `generator/src/app/cli.rs`, `generator/src/app/run.rs`, `generator/src/features/mydata.rs`.
   - Action: Add `--recover-exited-owner` CLI option, implement `RecoveryJournal`-backed claim/release/roster-plan/per-step `prepare -> ensure_labels -> sent -> save_progress -> done` state machine in `mydata.rs`, and keep `unsafe_code = "forbid"` + zero new code comments.
   - Proof: `scripts/dev/ci-generator.sh lint` passes.

2. **Add fault-injection and fencing tests in `generator/tests/mydata_driver.rs`**
   - Files: `generator/tests/mydata_driver.rs`.
   - Action: Add deterministic tests for label-before-send resume, response-before-progress resume with idempotent Bank replay, M2 2-customer pairing preservation, active-owner/input-mismatch fencing, completed-run idempotency, and CLI flag parsing.
   - Proof: `scripts/dev/ci-generator.sh test` passes (all generator unit, boundary, and `mydata_driver` tests + non-root `saltation-gen` image build/smoke).

3. **Full verification and independent review**
   - Files: `changes/generator-mydata-resume/review.md` (after verification).
   - Action: Commit clean implementation, run `python3 scripts/repo.py status --change generator-mydata-resume`, `python3 scripts/oracle_pr_route.py --local-change generator-mydata-resume`, and `python3 scripts/repo.py verify --change generator-mydata-resume --full`; run independent read-only review (`gpt-6.2-astra --effort low`), commit `review.md`, and re-verify final HEAD.
   - Proof: Complete `.evidence/<run>/evidence.json` with zero `failed`, `blocked`, or `not-run` checks and `repo.py status` clean.

## Expected byproducts and cleanup

- **Local generator Cargo volumes (`saltation-generator-cargo-registry`, `saltation-generator-cargo-target`)**: Existing shared Docker cache volumes; retain.
- **Verification evidence (`.evidence/<run>/evidence.json`)**: Git-ignored local proof; retain.

## Tests and proof

- `scripts/dev/ci-generator.sh lint`
- `scripts/dev/ci-generator.sh test`
- `python3 scripts/repo.py status --change generator-mydata-resume`
- `python3 scripts/oracle_pr_route.py --local-change generator-mydata-resume`
- `python3 scripts/repo.py verify --change generator-mydata-resume --full`

## Risks and mitigations

- **Risk: Login token is session-local and expires or is lost across process restarts.**
  - *Mitigation*: Re-authenticate cleanly per actor on resume (recording a fresh login step only when needed or re-issuing login outside completed product steps without duplicating completed product operations/labels).
- **Risk: Changing roster between initial run and resume breaks M2 two-customer pairing.**
  - *Mitigation*: Persist the selected actor sequence (customer_no, account_no, phone, password, label, instance, cycle) in the run document on first claim and drive strictly from that persisted plan on resume.
- **Risk: `comment-ratchet` or `unsafe_code = "forbid"` violation.**
  - *Mitigation*: Zero new code comments in `.rs` files; `scripts/dev/ci-generator.sh lint` and `repo.py verify --full` enforce both.

## Rollback or recovery

- Revert the squash commit to restore stateless `generator/src/features/mydata.rs` and CLI. No Bank, Oracle, or schema changes are involved.

## Open questions

None.
