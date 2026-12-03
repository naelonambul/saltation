# Review: product-operation-adoption

- **Reviewed commit**: `ebaa6d9` (base `52ce507`, branch `change/product-operation-adoption`)
- **Reviewer**: Independent read-only Astra Low (`gpt-6.2-astra --effort low`), 3 passes against `REVIEW.md` and approved `plan.md`
- **Verification evidence**: `.evidence/20261203T075512711750Z/evidence.json` (27/27 passed on `ebaa6d9`, including `oracle-integration` 1025.9s covering migration `0031`, `mydata_tier1` 4/4, and `mydata_tier2` 5/5)
- **Verdict**: **APPROVE** (Pass 3, 0 blocking findings remaining)

## Findings & Disposition

### Pass 1 (`cf2a936`) — Resolved in `43779f4`, `4adcd6e`, `29b79ee`
1. **BLOCKING — Unposted `installment::open` could disburse on the next business day and lacked terminal rejection**
   - *Disposition*: **Fixed in `43779f4` & `29b79ee`**. Added re-runnable migration `0031_installment_open_recovery.sql` (`decided_at`, `rejected` with `CHECK (rejected IN (0, 1))`), updated `installment/sql/{open_request,existing,reject_open}.sql` and `installment/mod.rs` to persist `decided_at`, pass it to Core, and durably commit `rejected = 1` on `ClosedDayNotPosted` or Core rejection (replaying `409 Conflict` without re-dispatching). Updated `bank/tests/migrations.rs` to `1..=31`.
2. **BLOCKING — Rollover tests omitted 4 operations (`installment::open`, `insurance::claim`, `savings::close`, `investment::withdraw`)**
   - *Disposition*: **Fixed in `4adcd6e`**. Added posted and unposted pre-rollover recovery cases for all 4 operations in `bank/tests/mydata_tier1.rs` and `bank/tests/mydata_tier2.rs`, including double-retry verification for rejected `installment::open` + fresh-key success.

### Pass 2 (`29b79ee`) — Resolved in `ebaa6d9`
3. **BLOCKING — Legacy pre-0031 `installment_open_request` rows with `decided_at IS NULL` fell back to `now`**
   - *Disposition*: **Fixed in `ebaa6d9`**. Legacy rows with `decided_at IS NULL` now perform **lookup-only recovery** (`product_movement::lookup` + `matches_command`), recovering an existing Core posting or durably committing `REJECT_OPEN` (`409 Conflict`) when absent, and never dispatching a new credit on a later business day. Added posted and unposted legacy `decided_at IS NULL` regression cases in `bank/tests/mydata_tier1.rs`.

### Pass 3 (`ebaa6d9`)
- All Pass 1 and Pass 2 blockers verified resolved with zero regressions.
- Invariants verified: fixed institution `998`, integer-only KRW/quantities, `#![forbid(unsafe_code)]`, zero new comments (`comment-ratchet` passed), narrow `write_scope`, no secrets or generated artifacts.
