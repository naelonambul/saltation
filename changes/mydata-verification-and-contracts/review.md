# Review: mydata-verification-and-contracts

- **Reviewed commit**: `112dbee` (base `03d8166`, branch `change/mydata-verification-and-contracts`)
- **Reviewer**: Independent read-only Astra Low (`gpt-6.2-astra --effort low`) against `REVIEW.md` and approved `spec.md` / `plan.md`
- **Verification evidence**: `.evidence/20261203T032456613680Z/evidence.json` (27/27 passed, including `oracle-integration` 954.8s with `mydata_tier1` and `mydata_tier2` in both `backfill-contracts` and `live-contracts`)
- **Verdict**: **APPROVE** (0 blocking findings)

## Findings & Disposition

1. **NON-BLOCKING — `generator/tests/boundaries/bank.rs` parses `Operation` declarations from Rust source text**
   - *Disposition*: **Noted**. Resolved runtime URLs and HTTP methods for all 18 MyData operations are already exercised against a live recording HTTP server in `generator/tests/mydata_driver.rs`; the new boundary test complements that by ensuring every `pub async fn` in `generator/src/shared/bank/mydata.rs` stays declared against the 6 product OpenAPI YAML files.
2. **NON-BLOCKING — `bank/tests/mydata_tier2.rs` compares `/mydata/v1/institutions` `services` with ordered equality**
   - *Disposition*: **Noted**. `bank/src/features/mydata/mod.rs` emits the 8 service identifiers in deterministic order matching `contracts/openapi/mydata.yaml`. Can be relaxed to set + length comparison if service ordering ever becomes dynamic.

## Invariants & Policy Checks

- `repo.py status --change mydata-verification-and-contracts`: `stage=implementation freshness=current approval=unverified readiness=ready`, `status: ok`.
- Fixed institution `998` (`살테이션은행`), integer-only KRW/quantities, `1..=16`-digit account validation, `CARGO_BUILD_JOBS=1`, `unsafe_code = "forbid"` in `generator/`, zero new comments (`comment-ratchet` passed), root `spec.md` byte-identical to approved packet copy, no secrets or generated metadata.
