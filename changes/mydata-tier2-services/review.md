# Independent Review — `mydata-tier2-services`

- **Reviewer**: OpenAI Codex CLI (`gpt-6.2-astra --effort low`, read-only)
- **Base**: `main` (`41f06c0`)
- **Reviewed commit**: `58bbc04` (`change/mydata-tier2-services`)
- **Final Verdict**: **APPROVE**

## Review Trail

### Pass 1 (`REQUEST_CHANGES`)
- **BLOCKING — Pension withdrawal cap**: `Withdrawal` enforced the 50M opening/contribution cap instead of allowing `1..=balance` (F-50). Fixed in `bank/src/features/pension/mod.rs` and `contracts/openapi/pension.yaml` (`maximum: 999999999999` bounded by locked balance), covered by 60M withdrawal test in `bank/tests/mydata_tier2.rs`.
- **BLOCKING — Partial SELL proportional cost basis**: Replaced `avg_unit_price * remaining` with widened `i128` `(cost * remaining) / qty` (zeroing both on full SELL), covered by 3-shares-for-5-KRW partial & full SELL assertions in `bank/tests/mydata_tier2.rs`.
- **BLOCKING — Account-wide investment valuation overflow**: Added `bank/src/features/investment/sql/other_holdings_value.sql` and checked total account valuation (`other_holdings + repriced_holding + cash <= LIMIT`) before committing trades.
- **BLOCKING — Migration `0029_insurance_auto_insured.sql` unprotected window & re-runnability**: Reordered to add named `insurance_policy_product_ck` (`ORA-02264` idempotent) BEFORE dropping the old unnamed `CHECK` constraint, and wrapped `CREATE TABLE` and `CREATE INDEX` in idempotent PL/SQL (`ORA-00955`) blocks.
- **BLOCKING — Split-Core retry & concurrency coverage**: Added pre-committed Core movement partial-failure recovery test (fresh `request_id`, single debit, single local posting) and simultaneous identical retry (`tokio::join!`) test to `bank/tests/mydata_tier2.rs`.
- **NON-BLOCKING — Checked totals**: Switched `savings/mod.rs` and `pension/mod.rs` totals to `checked_add`.

### Pass 2 (`REQUEST_CHANGES`)
- Confirmed all 6 Pass 1 items, zero added code comments, and no `unsafe`.
- Flagged that `Self::Deposit(x)` in `bank/src/features/investment/mod.rs` also needed the account-wide valuation `<= LIMIT` check before reserving/issuing the Core debit, and requested committed branch diff. Fixed using non-null Oracle sentinel `"!"` against `OTHER_HOLDINGS` and committed cleanly as `58bbc04`.

### Pass 3 (`APPROVE`)
- Verified `change/mydata-tier2-services` is cleanly committed at `58bbc04` with clean working tree.
- Verified `Self::Deposit(x)` binds non-null sentinel `"!"` to `OTHER_HOLDINGS` and rejects arithmetic overflow or account valuation above `LIMIT` before reserving or issuing the Core debit.
