# Review: mydata-tier1-services

- **Change ID**: `mydata-tier1-services`
- **Reviewed commits**: `47f2972` (initial implementation), `78a98fc` (first fix pass), `7b11298` (final reviewed implementation)
- **Reviewer**: Independent read-only review via `gpt-6.2-astra --effort low` (`codex-companion.mjs`)
- **Final verdict**: **APPROVE** on `7b11298`

## Execution Route Summary

- **Route**: Coordinator + 3 parallel workers (`gpt-6.2-astra --effort low`) on disjoint `FILES` + 1 independent read-only reviewer (`gpt-6.2-astra --effort low`).
- **Units**:
  - Unit 0 (Coordinator): `shared::product_movement`, `SALTATION_CORE_PRODUCT_SIGNING_KEY` Compose/Lab wiring, `rollover.job_completed` schema update.
  - Unit 1 (`gpt-6.2-astra --effort low`): `bank/src/features/mydata/**`, `contracts/openapi/mydata.yaml`.
  - Unit 2 (`gpt-6.2-astra --effort low`): `bank/migrations/0025_installment.sql`, `bank/src/features/installment/**`, `contracts/openapi/installment.yaml`.
  - Unit 3 (`gpt-6.2-astra --effort low`): `bank/migrations/0026_insurance.sql`, `bank/src/features/insurance/**`, `contracts/openapi/insurance.yaml`.
  - Unit 4 (Coordinator): `bank/src/features/mod.rs`, `bank/src/app.rs`, `bank/src/main.rs`, `bank/src/shared/db/migrations.rs`, `bank/tests/migrations.rs`, `bank/tests/mydata_tier1.rs`, root `spec.md`.

## Findings and Disposition

### Pass 1 (`47f2972`, Verdict: `REQUEST_CHANGES`)
1. **BLOCKING — Insurance bill `idem_key` collision across enroll & premium pay (`bank/src/features/insurance/mod.rs:438,461`)**:
   - **Disposition**: Acted on in `78a98fc`. Both enrollment (`billing_seq = 1`) and premium payments now persist the operation-scoped 64-char SHA-256 `p.key` in `insurance_premium_bill.idem_key`. Added live Oracle regression test reusing the same client key across enroll and premium pay.
2. **IMPORTANT — `installment.overdue` custom outbox event**:
   - **Disposition**: Dismissed. `contracts/codes/event-types.json` and `scripts/ops/test_event_contracts.py` enforce a closed event catalog where rollover jobs (`deposits::MaturityJob`, `installment::InstallmentOverdueJob`) emit `rollover.job_completed` (`job: "installment_overdue"`) rather than per-row custom events.
3. **IMPORTANT — Split-Core HTTP regression coverage (`bank/tests/mydata_tier1.rs`)**:
   - **Disposition**: Acted on in `78a98fc` and hardened in `7b11298`. Added `mydata_tier1_split_service_and_core_http_movements` exercising real loopback HTTP `/core/v1/movements` between `app::service_router` and `core_rpc::router()`.
4. **IMPORTANT — Optional `billing_seq` on premium payment (`bank/src/features/insurance/mod.rs:157`, `sql/due.sql`, `contracts/openapi/insurance.yaml`)**:
   - **Disposition**: Acted on in `78a98fc`. Added optional `billing_seq` (`>= 1`) in Rust, SQL, and OpenAPI.
5. **MINOR — OpenAPI account number digit pattern (`contracts/openapi/insurance.yaml`, `contracts/openapi/mydata.yaml`)**:
   - **Disposition**: Acted on in `78a98fc`. Added `pattern: "^[0-9]{1,16}$"`.

### Pass 2 (`78a98fc`, Verdict: `REQUEST_CHANGES`)
1. **IMPORTANT — `Payment.billing_seq` serialized as `null` breaks replay compatibility (`bank/src/features/insurance/mod.rs:160`)**:
   - **Disposition**: Acted on in `7b11298` with `#[serde(default, skip_serializing_if = "Option::is_none")]`.
2. **IMPORTANT — Split-Core test could early-return when signing key env var is unset (`bank/tests/mydata_tier1.rs:325`)**:
   - **Disposition**: Acted on in `7b11298` by executing the test in an isolated child process with `SALTATION_CORE_PRODUCT_SIGNING_KEY` set so the split-Core HTTP movement and balance (`460_000`) assertions always run.

### Pass 3 (`7b11298`, Verdict: `APPROVE`)
- Zero remaining findings.

## Verification References

- `cargo test --manifest-path bank/Cargo.toml --lib`: 108 passed, 0 failed.
- `cargo clippy --manifest-path bank/Cargo.toml --all-targets -- -D warnings`: passed.
- `cargo fmt --manifest-path bank/Cargo.toml --check`: passed.
- `scripts/dev/it-oracle.sh migrations`: passed (all 26 migrations applied cleanly on Oracle 19c).
- Live Oracle 19c `cargo test --locked --test mydata_tier1 -- --test-threads=1`: passed (end-to-end Tier 1 + same-key enroll/premium + isolated split-Core HTTP `/core/v1/movements` flow).
- Final `python3 scripts/repo.py verify --change mydata-tier1-services --full` run on the committed HEAD including this review record.
