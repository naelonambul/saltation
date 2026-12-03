# Independent Review — `mydata-generator-scenarios`

- **Reviewer**: OpenAI Codex CLI (`gpt-6.2-astra --effort low`, read-only)
- **Base**: `main` (`b67758c`)
- **Reviewed commit**: `5dabf22` (`change/mydata-generator-scenarios`)
- **Final Verdict**: **APPROVE**

## Review Trail

### Pass 1 (`REQUEST_CHANGES` on `f1ae213`)
- **BLOCKING — F-34 subject on MyData customer-level reads**: `GET /mydata/v1/institutions` and `GET /mydata/v1/accounts` (in `normal` and `M3`) used `"account"` instead of `"customer"` subject. Fixed via `customer_call!` in `generator/src/features/mydata.rs` and per-path subject assertions in `generator/tests/mydata_driver.rs` (`5dabf22`).
- **NON-BLOCKING — Credential extraction before login label**: Extracted `phone` and `password` from the roster document before persisting the login `Label` (`5dabf22`).
- Confirmed all 18 Tier 1/Tier 2 Bank HTTP helpers match OpenAPI contracts, `M1`..`M4` fidelity, zero comments, no `unsafe`, and architecture boundaries.

### Pass 2 (`APPROVE` on `5dabf22`)
- Verified `customer_call!` with `customer_no` on `/mydata/v1/institutions` and `/mydata/v1/accounts`, account subjects retained on `/mydata/v1/accounts/{account_no}/transactions` and account-linked mutations, per-path test assertions, and credential extraction before login label write.
- Verified full 27/27 passing evidence on clean commit `5dabf22` (`.evidence/20261203T000331090683Z/evidence.json`).
