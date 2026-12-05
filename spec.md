# Specification

## Summary

This specification defines the **data foundation** — the Rust bank, its Open-Banking-shaped API, the simulated ATM channel, the simulated card network channel, the customer mobile web app, the analyst admin web app, the Rust synthetic generator with ground truth, the Oracle 19c EE ledger, operational event logs, monitoring, the OCI ARM64 Docker Compose environment (`infra/compose/`), and the Docker-free x86-64 Terraform + Ansible VMware lab (`infra/lab/`) — together with the target **Kafka streaming, Apache Iceberg on Hadoop HDFS, Spark on Hadoop YARN, real-time FDS (`detect/`), offline medallion pipelines (`pipelines/`), and offline ML/ONNX workflows (`ml/`)** architecture delivered in subsequent stages.

The data foundation stages (1–8) fix the hooks downstream stages rely on: a transactional outbox, request and session correlation, versioned event payload contracts (`contracts/schemas/event-payloads.schema.json`), an `fds_detect`-shaped alert contract, and isolated `truth` storage.

References used for interface and data shapes:

- KFTC Open Banking user-institution API specification v3.3.6 (오픈뱅킹공동업무 이용기관 API명세서 v3.3.6, KFTC Open API portal, materials library). Paths, field names, types and lengths are followed where an equivalent exists; the document itself is not copied into the repository.
- The Korean financial MyData bank-sector data model, through the owner's analysis of a MyData-based target logical data model (customer, institution, product, integrated account, deposit account detail and transaction, loan account detail and transaction). Code-level values are pinned once the official MyData standard API document is obtained (see Open questions).

## Requirements

### Functional

**Customers, sessions and authentication**

- F-1. The bank stores customers with a synthetic connecting-information hash (`ci_hash`) in place of a resident registration number, a name, a mobile phone number, an address and a customer type (individual, sole proprietor). Persona and fraud role are never stored in the bank.
- F-2. A customer signs in with phone number and password (local login, simplified). Success issues a bearer access token with scopes `login inquiry transfer`, returns `user_seq_no`, and opens an authentication session. Tokens and sessions expire after 30 minutes of business-time inactivity. When an open customer session reaches its 30-minute inactivity deadline (`last_seen + 30 minutes`), its expiry is materialized idempotently with `ended_at` set to that effective expiry time, `end_reason = 'expired'`, and a `session.expired` business event written to `OUTBOX` in the same Oracle transaction — either lazily when a request presents an expired customer token or during day rollover (`auth_session_expiry`). Expiry materialization preserves the effective expiry time separately from the observation/recording time, cooperates with in-flight deferred activity touches so an admitted request cannot revive an expired session or lose a valid touch, and leaves previously closed sessions untouched.
- F-3. Every login attempt, including attempts for unknown phone numbers, is stored in Oracle with outcome, device, session (if any), source IP and region. Five consecutive failures lock the credential for 30 minutes of business time.
- F-4. Devices are identified by a client-supplied device identifier and stored per customer with first-seen and last-seen times; the first successful login from an unseen device is a new-device event.
- F-5. Password reset: the customer requests a reset; the bank issues a 6-digit code to a simulated SMS outbox; the customer submits phone, code and new password. Codes expire after 5 minutes of business time. The SMS outbox is readable only on the protected internal router.

**Accounts and products**

- F-6. Products: demand deposit (입출금), term deposit (정기예금), loan (대출). Each product has an immutable terms version (term in months, minimum and maximum amounts, early close allowed). No product carries an interest rate.
- F-7. Opening a demand deposit account assigns an account number, a 4-digit ATM PIN and an Open Banking `fintech_use_num` (24 characters) bound to that account.
- F-8. Term deposit: opening moves the principal from a linked demand deposit account to the term deposit account. Early close (by the customer) or maturity (by the day rollover) moves exactly the principal back to the linked account and closes the term account. Whichever runs first wins; the other is rejected because the account is closed.
- F-9. Loan: disbursement credits the principal to a linked demand deposit account and sets the loan account's balance (amount owed) to the principal. Repayment moves the repaid amount from the linked account and reduces the amount owed by exactly that amount. Repayment above the amount owed is rejected; the loan account closes at zero.
- F-10. All ledger amounts are whole Korean won, `NUMBER(15,0)`, between 1 and 999,999,999,999 per operation. The ledger is KRW only; a card payment's original currency and amount (F-42) are attributes, not ledger money.
- F-11. Account status is active, dormant or closed, with a status history. An account with no customer-initiated transaction (an approved card payment counts as one) for 365 business days becomes dormant in the day rollover; a dormant account becomes active again on its next customer-initiated transaction, and both changes are recorded.

**MyData read projection, installment finance and insurance (Tier 1 & Tier 2)**

- F-44. **Fixed institution and integer-only money invariant:** All Tier 1 and Tier 2 MyData read projections, installment contracts, insurance policies, installment savings plans, investment sub-ledger accounts and pension accounts operate under Saltation's fixed institution code `998` (`살테이션은행`) and reference Saltation's `1..=16`-digit `account.account_no` directly (no external institution lookup or variable-width external account key). Every monetary amount and share quantity across schemas, SQL, Rust types and HTTP contracts is a whole integer (`NUMBER(15,0)` / `i64`); no interest rates, fractional ratios, fractional shares or decimal/floating-point fields are stored or returned.
- F-45. **MyData read projection (`/mydata/v1/*`):** Authenticated customers (`inquiry` scope, subject to F-27a maintenance window) can query: (a) `GET /mydata/v1/institutions` returning the fixed institution `998` and product catalog; (b) `GET /mydata/v1/accounts` returning an integrated customer view across Saltation accounts (`DEMAND`, `TERM`, `LOAN`), installment contracts (`INSTALLMENT`), insurance policies (`INSURANCE`), installment savings plans (`SAVINGS`), investment accounts (`INVESTMENT`, with `balance_amt = cash_balance + sum(quantity * last_unit_price)`) and pension accounts (`PENSION`) with integer `balance_amt` and `withdrawable_amt` (`balance` for active/dormant `DEMAND`, `0` otherwise) — evaluated within a single `READ ONLY` Oracle snapshot (which provides database snapshot isolation across tables; multi-step split-role product operations are eventually consistent until Service finalization completes); and (c) `GET /mydata/v1/accounts/{account_no}/transactions` returning unified chronological transactions for the customer's own account across all channels (`MOBILE`, `INBOUND`, `ATM`, `CARD`, `PRODUCT`, `SYSTEM`) directly from `account_transaction` and `transfer` without double counting.
- F-46. **Principal-only installment finance (`/installment/v1/*`):** Authenticated customers (`transfer` scope for mutations, `inquiry` scope for reads, subject to F-27a) can open a principal-only installment contract (`POST /installment/v1/contracts`, idempotent, integer `principal` 1..=50,000,000 KRW, `installment_count` 2..=60 with `principal >= installment_count`), view contracts and schedules (`GET /installment/v1/contracts`, `GET /installment/v1/contracts/{contract_no}`), and make integer repayments (`POST /installment/v1/contracts/{contract_no}/repay`, idempotent). Equal-principal schedules use exact integer division (`base = principal / count`, `remainder = principal % count`, with `remainder` added to the final installment so `sum(scheduled_amt) == principal`). Disbursement and repayment execute exclusively through the Core product-movement contract (`LOAN_DISBURSEMENT` credit and `LOAN_REPAYMENT` debit, `product_domain = "installment"`). Day rollover (`installment_overdue`) marks past-due `SCHEDULED` installments as `OVERDUE`.
- F-47. **Synthetic insurance with auto/guarantee products and insured-party relations (`/insurance/v1/*`):** Authenticated customers (`transfer` scope for mutations, `inquiry` scope for reads, subject to F-27a) can enroll a synthetic policy (`POST /insurance/v1/policies`, idempotent, fixed `product_code` in `LIFE | HEALTH | PROPERTY | AUTO | GUARANTEE`, integer `monthly_premium` 10,000..=5,000,000 KRW, integer `coverage_limit` 1,000,000..=500,000,000 KRW, `term_months` 12..=120, optional `insured_parties` list of up to 5 entries each with `insured_name`, `relation_code` in `SELF | SPOUSE | CHILD | PARENT | OTHER`, and optional `vehicle_no`; when `product_code` is `AUTO`, at least one insured party with a non-empty `vehicle_no` is required), view policies, insured parties, premium bills and claims (`GET /insurance/v1/policies`, `GET /insurance/v1/policies/{policy_no}`), pay a premium (`POST /insurance/v1/policies/{policy_no}/premiums/pay`, idempotent), and submit a synthetic claim (`POST /insurance/v1/policies/{policy_no}/claims`, idempotent). Premium collection and approved claim payouts execute exclusively through the Core product-movement contract (`INSURANCE_PREMIUM` debit and `INSURANCE_CLAIM_PAYOUT` credit, `product_domain = "insurance"`). Claims record `claim_decided_at` (business time of decision) separately from `bank_settled_at` (Core movement settlement business time) for point-in-time FDS features.
- F-48. **Principal-only installment savings schedule (`/savings/v1/*`):** Authenticated customers (`transfer` scope for mutations, `inquiry` scope for reads, subject to F-27a) can open a principal-only installment savings plan (`POST /savings/v1/plans`, idempotent, integer `monthly_amount` 10,000..=5,000,000 KRW, `term_months` 3..=60), which immediately collects installment #1 from the linked demand account via Core (`SAVINGS_CONTRIBUTION` debit, `product_domain = "savings"`) and creates `term_months` monthly schedule rows (`seq = 1` `PAID`, `2..=term_months` `SCHEDULED`), view plans and schedules (`GET /savings/v1/plans`, `GET /savings/v1/plans/{plan_no}`), pay the next unpaid (`SCHEDULED` or `MISSED`) installment (`POST /savings/v1/plans/{plan_no}/contribute`, idempotent, via Core `SAVINGS_CONTRIBUTION` debit; when all installments are `PAID`, plan status transitions to `MATURED`), and close an `ACTIVE` or `MATURED` plan (`POST /savings/v1/plans/{plan_no}/close`, idempotent), crediting `total_paid_amount` back to the linked demand account via Core (`SAVINGS_PAYOUT` credit, `product_domain = "savings"`). Day rollover (`savings_missed`) marks past-due `SCHEDULED` installments (`due_date < business_date`) on `ACTIVE` plans as `MISSED`.
- F-49. **Integer investment sub-ledger (`/investment/v1/*`):** Authenticated customers (`transfer` scope for mutations, `inquiry` scope for reads, subject to F-27a) can open a synthetic investment account linked to a demand account (`POST /investment/v1/accounts`, idempotent, optional `initial_deposit` `0..=500,000,000` KRW), view accounts, holdings and recent trades (`GET /investment/v1/accounts`, `GET /investment/v1/accounts/{inv_account_no}`), fund cash from the linked demand account (`POST /investment/v1/accounts/{inv_account_no}/deposit`, idempotent, via Core `INVESTMENT_DEPOSIT` debit, `product_domain = "investment"`), withdraw cash to the linked demand account (`POST /investment/v1/accounts/{inv_account_no}/withdraw`, idempotent, via Core `INVESTMENT_WITHDRAWAL` credit, `product_domain = "investment"`), and execute integer `BUY`/`SELL` trades (`POST /investment/v1/accounts/{inv_account_no}/trades`, idempotent, `symbol_code` `[A-Z0-9]{1,12}`, `symbol_name`, integer `quantity >= 1`, integer `unit_price >= 1`, `gross_amount = quantity * unit_price <= 999,999,999,999`). Trades settle strictly inside the investment sub-ledger against `cash_balance` and `investment_holding` without calling Core; integer average unit price is maintained via exact integer floor division (`cost_basis / quantity`), and `market_value = quantity * last_unit_price`.
- F-50. **Principal-only synthetic pension accounts (`/pension/v1/*`):** Authenticated customers (`transfer` scope for mutations, `inquiry` scope for reads, subject to F-27a) can open a synthetic pension account (`POST /pension/v1/accounts`, idempotent, `pension_type` in `IRP | PERSONAL`, optional `initial_contribution` `0..=50,000,000` KRW; initial status is `ACTIVE`, including zero-funded opening), view accounts and transactions (`GET /pension/v1/accounts`, `GET /pension/v1/accounts/{pension_no}` exposing `total_contributed`, `total_withdrawn`, `total_received`, and `balance`), contribute cash (`POST /pension/v1/accounts/{pension_no}/contribute`, idempotent, via Core `PENSION_CONTRIBUTION` debit, `product_domain = "pension"`, permitted only while status is `ACTIVE`), and withdraw or receive pension payouts (`POST /pension/v1/accounts/{pension_no}/withdraw`, idempotent, `tx_type` in `WITHDRAWAL | PAYOUT`, integer `amount` `1..=min(balance, 999,999,999,999)`, via Core `PENSION_PAYOUT` credit, `product_domain = "pension"`). Lifecycle transitions: partial `PAYOUT` transitions `ACTIVE` to `PAYOUT` (where further `PAYOUT` and `WITHDRAWAL` are allowed, while new `CONTRIBUTION` is rejected); exhausting the entire remaining balance (`amount == balance`) via either `WITHDRAWAL` or `PAYOUT` transitions the account permanently to `CLOSED`, where all new monetary mutations are rejected (reads and matching completed replays remain allowed).
- F-51. **Core product-movement reasons and DEMAND-only settlement invariant:** The Core product-movement contract (`POST /core/v1/movements` and `product.movement` event schema) supports six additional `MovementReason` values: `SAVINGS_CONTRIBUTION`, `INVESTMENT_DEPOSIT` and `PENSION_CONTRIBUTION` (valid for `debit` and `transfer`), and `SAVINGS_PAYOUT`, `INVESTMENT_WITHDRAWAL` and `PENSION_PAYOUT` (valid for `credit` and `transfer`). All Core product movements across all `MovementReason` variants settle exclusively against `DEMAND` accounts; any leg referencing a non-`DEMAND` account (`TERM`, `LOAN`) is rejected authoritatively in Core under lock with `ACCOUNT_SUBTYPE_NOT_ALLOWED` (precedence: `ACCOUNT_NOT_FOUND` -> `ACCOUNT_SUBTYPE_NOT_ALLOWED` -> `ACCOUNT_NOT_ACTIVE` -> `INSUFFICIENT_BALANCE`) without ledger posting, and product services enforce `DEMAND` (+ `ACTIVE` on fresh enrollment/opening, preserving retry/recovery) on linked-account resolution.

**Transfers, payees, inbound funds and cash**

- F-12. A customer registers, lists and deletes payees (bank code, account number, holder name, alias); registration time, channel and session are recorded.
- F-13. A recipient inquiry (`/v2.0/inquiry/receive`) returns the destination holder name.
- F-14. A transfer moves money from the customer's demand deposit account to another in-bank account or to a simulated external counterparty account. Transfers to unregistered payees are allowed and recorded as such. A transfer to the same account is rejected.
- F-15. Inbound external funds (salaries, merchant settlements, unrelated external senders) arrive through `/v2.0/transfer/deposit/fin_num`, called by a simulated counterparty client authenticated with client credentials (scope `oob`).
- F-16. Limits (defaults, configurable): mobile transfers 50,000,000 KRW per account per business day; ATM cash withdrawal 1,000,000 KRW per transaction and 6,000,000 KRW per account per business day; no limit on cash deposits. Exceeding a limit rejects the request.
- F-17. The simulated ATM authenticates an ATM session with terminal ID, account number and PIN (three consecutive wrong PINs lock ATM access for the account until the next business day), then performs cash withdrawal, cash deposit and balance inquiry. ATM sessions expire after 3 minutes of business time.
- F-18. Every money-moving request carries an idempotency key, scoped by client (customer, counterparty client, card network client or ATM terminal); for Open Banking-shaped requests the key is `bank_tran_id`. The bank stores a hash of the canonical request. A repeat with the same key and hash returns the original result; with a different hash it is rejected. Concurrent duplicates resolve through the unique constraint: one executes, the others return its result.
- F-19. Rejected attempts (insufficient balance, limit exceeded, invalid or closed account, same-account transfer, locked credential, wrong PIN, blocked or unknown card, unauthorized, idempotency conflict) are stored in Oracle with their response codes and no balance effect.

**Debit card**

- F-40. A debit card is bound to one demand deposit account and has a synthetic 16-digit card number, unique in the bank, with a prefix no real issuer uses, and a status (active, blocked). Cards are created by seeding (F-29). There is no PIN, security code, expiry date, card limit or card management by the customer.
- F-41. A card payment arrives from the simulated card network, a counterparty client authenticated with client credentials (scope `card`; seeded like the inbound-deposit clients of F-15, which have scope `oob`) on :8080 at `POST /card/v1/authorize`, as one authorization message: idempotency key, card number, amount, currency, merchant name, merchant category code (4 digits), merchant country (ISO 3166-1 alpha-2), entry mode (`in_person` or `online`) and, for `in_person` only, the latitude and longitude of the place of payment in decimal degrees. The bank keeps no merchant register and stores these attributes exactly as sent. The country and coordinates describe the merchant, not the customer. An approved payment debits the card's account at once; there is no hold, clearing, refund or reversal.
- F-42. Currencies and fixed rates: KRW; USD at 1,300 KRW per dollar; EUR at 1,400 KRW per euro; JPY at 900 KRW per 100 yen; CNY at 200 KRW per yuan. Amounts are positive integers in whole currency units, and a JPY amount is a multiple of 100, so the KRW amount is exact and computed with integers only; the KRW amount must be within F-10. Another currency, a non-conforming or out-of-range amount, or coordinates that are missing for `in_person`, present for `online` or out of range make the message invalid: it is refused as a malformed request and not stored as a payment attempt. The bank does not check that a currency fits a country.
- F-43. A well-formed payment is approved when the card exists and is active, its account is active or dormant, and the balance covers the KRW amount; otherwise it is declined (unknown card, blocked card, closed account, insufficient balance). Approved and declined payments are both stored with all their attributes (F-19); a decline for an unknown card has no account and keeps the card number as sent. Apart from F-10 the balance is the only limit. A card payment has channel `CARD` and no customer session or device; its simulated context (F-31) describes the card network client, never the customer.

**Ledger (simple, single-entry)**

- F-20. Every money movement writes one transaction row per in-bank account it affects, with a signed amount and the balance after, and one `TRANSFER` record of a kind: `transfer`, `inbound`, `atm_cash`, `term_open`, `term_close`, `loan_disburse`, `loan_repay`, `card_payment`. Counterparty bank code, account number and name are stored where they exist (null for cash; for a card payment only the name, which is the merchant name).
- F-21. Sign rules: for demand and term accounts the balance is money held; for loan accounts the balance is money owed. `transfer`, `term_open` and `term_close` rows between two in-bank accounts have equal and opposite amounts; `loan_disburse` and `loan_repay` rows on the demand and the loan account have equal amounts with the same sign; a `card_payment` has one row, on the card's account, with the negative KRW amount.
- F-22. A single shared ledger component is the only code that writes account balances and transaction rows. Every operation that touches more than one account locks all of them with `SELECT ... FOR UPDATE` in ascending account-ID order, and writes rows, balances, daily totals and outbox events in one database transaction.
- F-23. Daily close, per business date and account: opening balance plus the sum of that date's rows equals the last `balance_after` of that date; every `TRANSFER` satisfies F-21. Results are stored, and a mismatch is reported in `app.log`, a metric and the admin web app.
- F-24. Corrections are new reversing rows referencing the original; transaction rows are never updated or deleted.

**Simulated clock and day rollover**

- F-25. The bank reads business time only from its simulated clock, whose state is persisted in Oracle. Each operation reads business time once, at its start, and uses that value for all its records.
- F-26. Modes: `backfill` (initial) and `live`. In backfill the generator sets and advances the clock through the internal interface, forward only. Advancing waits until in-flight operations finish (rejecting the advance after 10 seconds) and blocks new operations until it completes. The switch to live is one-way and sets the clock to wall-clock time, which must not be earlier than the current business time. In live mode the clock follows wall-clock time.
- F-27. Day rollover runs once for every business date crossed, in date order, in both modes: customer and ATM session expiry, term deposit maturities, dormancy, then daily close. Features register their rollover jobs with a shared rollover registry at startup; the clock advance (backfill) and a scheduler (live) invoke the registry.
- F-27a. Daily settlement maintenance window: following Korean banking practice, each KST business day begins with a 30-minute settlement maintenance window (`00:00:00` to `00:29:59.999999` KST, evaluated against each operation's single F-25 business time; configurable via `SALTATION_MAINTENANCE_MINUTES`, default `30`, `0` disables for clock-independent short fixtures). During this window, the bank rejects all customer and channel routes (`/v2.0/*`, `/oauth/2.0/*`, `/atm/*`, `/card/*`, `/mydata/*`, `/installment/*`, `/insurance/*`, `/savings/*`, `/investment/*`, `/pension/*` — including login, password reset, balance and transaction inquiries, payees, transfers, deposits, loans, MyData read projections, installment finance, insurance, installment savings, investment, pension, ATM sessions and cash, and card authorizations) before execution with HTTP `503`, `rsp_code` `A0013`, Korean message `"일일 정산 점검 중입니다"`, and a `Retry-After` header giving the seconds remaining until the window ends. A maintenance rejection is a transient pre-execution gate (exempt from F-18/F-19/F-43 persistence): it does not claim `bank_tran_id` or `idempotency_key`, does not insert `TRANSACTION_REQUEST` or `CARD_AUTHORIZATION`, and does not emit `card.declined` or `atm.operation`, so a retry after `00:30` with the same key executes normally; `request.completed` is still recorded in `OUTBOX` (F-35). Automated clients must not hot-retry a `503` carrying `Retry-After` while business time remains inside the window. Only operational/management routes (`/admin/*`, `/internal/*`, `/healthz`, `/readyz`, `/metrics`) and in-process day-rollover jobs (F-27, including F-8 term-deposit maturities, F-46 installment overdue marking, and F-48 savings missed-installment marking) remain available during the window. The generator does not schedule customer or channel operations inside the maintenance window.
- F-28. Every business record carries business time; every record also carries system (wall-clock) recording time. No business time column has a database default.

**Seeding and generator**

- F-29. The generator creates customers, credentials, accounts, debit cards, ATM terminals (each with the latitude and longitude of its location, decimal degrees, in Korea), counterparty clients, counterparties and analyst accounts through the internal seeding interface, not through customer channels.
- F-30. The generator drives all customer, ATM, card and counterparty activity through the same public, ATM, card network and inbound-deposit interface contracts the bank exposes, on :8080 with the required channel credentials (see Runtime topology), in backfill (365 business days ending before the switch to live) and then in live mode.
- F-31. Each generator request carries an opaque request ID (ULID) and simulated context: source IP, region and device ID. The bank stores the request ID on every request record, transaction row and log event the request produces, and trusts simulated context only with a valid simulation token. At startup the generator calls `GET /internal/v1/sim/preflight` with both tokens. This protected route requires X-Internal-Token and returns the resolved RequestContext as `{ "listener": "generator"|"public", "human": bool }`. It has no customer subject or F-34 label obligation. Abort immediately on failure or unless listener is "generator" and human is false.
- F-32. Personas: office worker, student, self-employed, elderly, each with a behaviour model (salary days, recurring payments, cash habits, card habits, active hours, devices, locations). Fraud actors play scenarios A to G; benign lookalikes play legitimate travel, card payments during a real trip abroad, online shopping at foreign merchants, new phone, one-off large purchase and shared household network (see the scenario matrix). Card payments in Korea are in won. Card payments abroad are never in won: they use yen in Japan, yuan in China, euros in euro-area countries, or dollars, which are valid in every foreign country and are the only currency elsewhere. Lookalike and fraud card payments overlap in amount, hour and country, so that no single attribute separates them. Normal mobile visits combine a balance inquiry and transfer into a single deterministic visit (`login` → `balance` → `transfer` within one F-2 30-minute session and device/region context) for most normal transfers while keeping a configurable share of standalone `login` → `transfer` visits (so the presence of a prior balance inquiry never leaks the ground-truth label), and fraud scenarios A to G and benign lookalikes retain fresh logins so detection signals are preserved. Normal card use is capped in `generator/config` (default: about 100 payments per customer per year) to keep the backfill within N-4.
- F-33. Scenario frequencies start from published statistics and are scaled by a configurable amplification factor recorded in each run manifest. Defaults: population 20,000 customers; amplification and yearly instance counts as in the scenario matrix, with sources documented in `generator/config`.
- F-34. Ground truth: before sending a request, the generator records a label for its request ID per subject the request involves. The subject is an account number for account events and the customer number for customer-level events (login, password reset, device, payee). Labels are `normal`, `lookalike`, `A`..`G`, or `M1`..`M4` (MyData Tier 1/Tier 2 product fraud scenarios) with a scenario instance ID. A card payment's subject is the card's account; the generator never sends an unknown card number. A B-to-C transfer has a B label for the sender's account and a C label for the receiver's account. For `term_open`, where the bank assigns the new term-deposit account number only in its response, the generator pre-labels the known payer account on `term_open` and labels both the payer and term-deposit accounts on `term_close`. Bank-originated events (rollover jobs) have no request ID and are not labelled. Requests classified as `PUBLIC` are human sessions and are excluded from labelled datasets.
- F-52. **MyData Tier 1 & Tier 2 generator scenarios (`generator-mydata`):** The unified Rust generator exposes `saltation-gen generator-mydata --run-id <id> [--normal-count <n>] [--fraud-cycles <n>]` using the existing seeded customer roster in MongoDB `truth.roster` and the bank's public customer APIs (`/mydata/v1/*`, `/installment/v1/*`, `/insurance/v1/*`, `/savings/v1/*`, `/investment/v1/*`, `/pension/v1/*`) with integer-only KRW amounts and fixed institution `998`. Every request records its F-34 ground-truth label in `truth.labels` before dispatch. Normal actors exercise the full Tier 1 & Tier 2 lifecycle (`installment`, `insurance` including `AUTO` with `insured_parties`, `savings`, `investment` deposit/trades/withdraw, `pension`, and `mydata` read projections). Each fraud cycle executes four labeled FDS scenarios: `M1` (short-tenure rapid high-value health insurance claims), `M2` (shared-vehicle organized `AUTO` insurance ring across distinct customers sharing `vehicle_no`), `M3` (bust-out high-principal installment loan without repayment), and `M4` (rapid investment wash/layering trades + immediate withdrawal and immediate early pension `WITHDRAWAL`).

**Business event logs**

- F-35. Every business event is written to the `OUTBOX` table in the same Oracle transaction as the state it describes, including rejected attempts and authentication events: login success and failure, logout, session expiry, password reset request and completion, new device, payee change, request outcome (every API request, with channel, endpoint, response codes and duration), ATM session and operation (with the terminal's region and coordinates), card payment approved and declined (with all F-41 attributes), status changes, rollover jobs. For multi-step product routes (`/installment/v1/*`, `/insurance/v1/*`, `/savings/v1/*`, `/investment/v1/*`, `/pension/v1/*`), Core writes the ledger-atomic `product.movement` event inside the Core movement transaction, while the public Service outcome middleware records the single canonical public `request.completed` event with the final HTTP status, response codes, and end-to-end handler duration. For Core-owned mutations whose remote completion state cannot be proven within the bounded reconciliation deadline (`Unknown`), Service records its actual error `request.completed` with `"core_completion": "unknown"` rather than suppressing completion without proof of Core commit.
- F-36. An outbox relay delivers every F-35 business event at least once in event-ID order in batches of 500, then deletes the delivered rows in the same batch; delivered rows are not kept in Oracle. In the data foundation, the relay inserts events into MongoDB `bank_logs` (`_id` = `event_id`, journaled write acknowledgement, duplicate keys ignored). The relay operates in **Phase 1 Dual-Sink** mode, continuing MongoDB `bank_logs` delivery while also publishing the same events to Apache Kafka. During dual-sink operation, the relay deletes the outbox rows only after both sinks acknowledge delivery. Preserve the existing operational log contract until Kafka-to-Bronze delivery is proven. Direct MongoDB `bank_logs` delivery may then be retired in a separate change. All F-35 business events (including auth, rejected attempts, and `request.completed`) remain on the single outbox relay path. One relay worker to start; more only if measurement shows the backfill rate is not met.
- F-36a. Outbox capacity: `OUTBOX` lives in a dedicated tablespace with autoextend and a 4 GB maximum, so it can never consume the rest of the database or the host disk. Alerts fire at 10,000 undelivered events or 30 seconds of delivery lag. During backfill the generator stops sending requests and advancing the clock while more than 50,000 events are undelivered, and resumes below 10,000. If the outbox tablespace is full anyway, operations that must write an event fail and roll back with a retryable error; events are never skipped.
- F-37. Every event uses the versioned JSON envelope (see Interfaces) with string identifiers and ISO-8601 timestamps only.

**Mobile web app (customer)**

- F-38. Sign in; view accounts, balances, term deposits and loans; view transaction history with pagination; manage payees; recipient inquiry and transfer; open and early-close a term deposit; take and repay a loan; reset password.

**Admin web app (analyst)**

- F-39. Analyst sign-in (analyst accounts, seeded). Search customers by name, phone or customer number; view a customer's accounts and balances, debit cards, term deposits, loans, payees, devices, recent sessions and login attempts; view an account's transactions with filters (date range, channel, direction, amount); view a transfer's rows and request outcome; view an account's card payments, declined ones included, with merchant name and category, country, currency, original amount, entry mode and coordinates; view an ATM transaction's terminal with its coordinates; view daily close results. Analysts cannot move money.

### Non-functional

All performance figures are server-side (request received to response sent) on the development host, with Saltation within its N-7 budget.

- N-1. **Transfer latency:** at a sustained 50 transfers per second for 10 minutes between random in-bank accounts: p50 ≤ 50 ms, p95 ≤ 300 ms, p99 ≤ 1,000 ms; row-lock wait p95 ≤ 50 ms; at least 99.9% of requests succeed (business rejections excluded).
- N-2. **Hot account:** 50 transfers per second into one account from at least 200 sender accounts for 5 minutes: p95 ≤ 500 ms, same success rate.
- N-3. **Saturation point:** stepped load of 25, 50, 100 and 200 transfers per second, 3 minutes per step; the first step whose p95 exceeds 300 ms is above 100 per second; the limiting resource (lock wait, disk, CPU, connection pool) is recorded.
- N-4. **Backfill throughput:** at least 55 generated operations per second sustained under N-6 OWASP Argon2id parameters within the N-7 OCI 4 vCPU budget, where an operation is one API request; with normal mobile session reuse (F-32), the default population produces about 8.3 to 8.7 million requests per business year (about 415 to 435 per customer, including logins, inquiries and about 100 card payments), so the 365-day backfill completes within 48 hours.
- N-5. **Correctness:** zero daily-close mismatches, zero duplicate money movements and zero `TRANSFER` records violating F-21, after every load test and run.
- N-6. **Security cost settings:** password and PIN hashing uses OWASP-minimum Argon2id (`m=19456 KiB, t=2, p=1` by default) with parameters fixed in configuration and not weakened for backfill (the plan measures and records Argon2 concurrency and ARM64 login cost).
- N-7. **Resource budget:** On the OCI Ampere A1 ARM64 host (4 vCPU, 24 GB RAM, Docker Compose), size CPU and memory limits before a new or materially changed service enters regular operation. Run representative workloads and measure per-container CPU demand, peak memory use, and host headroom. New Compose CPU and memory ceilings may be omitted for these sizing runs. After the tests, set and apply explicit per-container Compose CPU and memory ceilings for regular operation based on the measurements. For each supported combination of active containers, including drivers, observability, and the edge connector, the combined ceilings must fit within the host's 4 vCPU and 24 GB RAM while leaving headroom for the OS and co-hosted services. Record the resulting limits in Compose and update `check_compose_budget.py` accordingly. Configure YARN scheduler vcore and memory allocations as needed to run Spark workloads during sizing. N-8 applies to sizing runs and regular operation. On-demand batch compute (Spark on YARN ETL and offline ML training) runs during the F-27a maintenance window (`00:00`–`00:30` KST) or while `generator`/`loadtest` is idle so concurrent active CPU stays within 4 vCPU. Oracle redo logs are sized for the backfill write rate (initially three groups of 1 GB); the database runs in NOARCHIVELOG mode (development system; crash recovery only); the undo tablespace has a 4 GB maximum.
  - For the native x86-64 deployment, derive VM CPU and memory allocations from repeated representative workload measurements. For both environments, document the service topology, load-driver placement, offered load, configured limits, ledger correctness, and host health. Keep raw captures in ignored `.evidence/` and follow `REVIEW.md` for Oracle Database performance measurements. OCI acceptance requires OCI measurements under N-1 through N-3, N-5, N-7, and N-8.
- N-8. **Container stability:** during generator acceptance tests, the extended generator milestone and load tests, no Saltation container is OOM-killed or restarted, and all Saltation containers keep their health status.
- N-9. **Storage and retention:** Saltation uses at most 70 GB of the block volume. Retention: Oracle keeps all data; MongoDB `bank_logs` 18 months (until optionally retired after Iceberg cutover); delivered outbox rows are deleted on delivery (F-36); Apache Kafka retains a bounded rolling window sized for the supported Bronze replay and recovery period; Apache Iceberg (`bronze`, `silver`, `gold_dw`, `ai_ready`) retains curated columnar history within the block volume budget; Loki 14 days; Prometheus 15 days; `app.log` rotated daily, 7 files kept. An alert fires when Saltation's data volumes exceed 80% of the budget. Data beyond Oracle's budget is archived in a later change.
- N-10. **Portability and environment split:** The Rust applications and Kafka, Hadoop HDFS, Iceberg, and Spark on YARN run on **OCI ARM64** via Docker Compose (`infra/compose/`) and on **local x86-64** via Terraform + Ansible (`infra/lab/`, `win-vmware-lab`, native Linux VMs). Pin OCI images to explicit `linux/arm64` tags. Document the local Oracle image build and any downstream image built from a verified architecture-specific release. Rust applications must build for both `linux/arm64` and `linux/amd64`.
- N-11. **Operability:** one `docker compose up` starts all server-side services after documented prerequisites (the Oracle image built locally, secrets and the Cloudflare tunnel token in `.env`); every service has a health check, and all report healthy within 10 minutes of start (Oracle first start excluded). The mobile web app needs no installation.
- N-12. **Observability:** the bank exposes Prometheus metrics (request rate and latency histograms per endpoint, per-statement latency histograms by statement name, transfer outcomes, row-lock wait, DB pool usage, outbox lag, daily-close mismatches) on a separate metrics listener, and writes operational logs as JSON lines to `app.log`: one line per request with request ID, session ID, endpoint, status, duration, statement count and slowest statement. Per-statement lines with SQL text are written only at debug level. Grafana dashboards show N-1 percentiles, error rates, outbox lag and container resources.
- N-13. **Partitioning is optional.** The design meets N-1 to N-5 without Oracle Partitioning. Tables carry business date so monthly interval partitioning can be enabled later if the license permits it.

### Scenario matrix

Counts are scenario instances. For the extended generator milestone, "Year" is the 365-day backfill at the default amplification and "Live" is the minimum in the 24-hour live run. Counts per year at amplification 1 and the default amplification factor (20) are set in `generator/config` with their sources. The nine-day acceptance test uses declared quotas sized for its window.

| Scenario | Generator actions | Required records | Year | Live |
|---|---|---|---|---|
| A account takeover | failed-login burst from a new device and foreign or new region; password reset; login; payee registration; high-value transfer to the new payee | `LOGIN_ATTEMPT` failures, `PASSWORD_RESET`, `DEVICE` new, `PAYEE`, `TRANSACTION_REQUEST`, `TRANSFER` + rows; events `login.failed`, `password_reset.*`, `device.new`, `payee.added`, `request.completed` | 200 | 2 |
| B voice-phishing victim | elderly-leaning victim, own device; early close of a term deposit or a loan; transfers to new payees that are mule accounts; large ATM withdrawals | `TRANSFER` (`term_close` or `loan_disburse`), `transfer` rows to C accounts, `atm_cash` rows, `ATM_SESSION`; events as above plus `atm.*` | 200 | 2 |
| C money mule | new or dormant account; inbound transfers from B victims and external senders; ATM withdrawals soon after; devices or IPs shared with other mules | inbound `transfer` and `inbound` rows, `atm_cash` rows, `ACCOUNT_STATUS_HISTORY` (dormant→active), shared `DEVICE` IDs | 100 accounts | 2 |
| D structuring | cash deposits split across at least 3 business days and at least 2 accounts, each account's daily cash total between 9,000,000 and 9,999,999 KRW (simulated reporting threshold 10,000,000 KRW per account per business day) | `atm_cash` rows, `DAILY_ACCOUNT_TOTAL` cash-in | 100 | 2 |
| E velocity or amount anomaly | standalone: a burst of transfers or one amount far above the customer's baseline, no A–D or G pattern | `transfer` rows | 300 | 2 |
| F time or location anomaly | standalone: activity at hours the persona never uses, or from a foreign or unusual region, no A–D or G pattern | `LOGIN_ATTEMPT`, `AUTH_SESSION` with region, `request.completed` events | 300 | 2 |
| G card misuse abroad | card payments in a foreign country, in person or online, in a currency valid for the country (F-32), at merchants the customer never paid before, while the customer's own sessions and ATM use within a configured window (default 24 hours) around the payments are in Korea; in some instances small test payments before large ones, in some a declined payment | `CARD_AUTHORIZATION` approved (and declined where played), `card_payment` rows, the customer's `AUTH_SESSION` or `ATM_SESSION` in Korea within the window; events `card.authorized`, `card.declined` | 200 | 2 |
| Benign lookalikes | travel (foreign region), trip abroad with in-person card payments (with or without a foreign login), foreign online shopping by card, new phone, one-off large purchase, shared household network | as for E/F/G and A without fraud steps | 2,000 | 7 |

Scenario instances never overlap a single subject at the same time; every instance has one primary label.

## User experience and behavior

- **Mobile web (customer, Korean UI):** login (phone, password) and password reset; home with account cards and balances; account detail with transaction list (date, time, `print_content`, amount, balance after); transfer flow: choose payee or enter bank and account → recipient inquiry shows holder name → amount → confirm → result with response message; payees; products (open term deposit, take loan); term deposit and loan detail with early close and repay.
- **Admin web (analyst, Korean UI):** login; customer search; customer 360 view (profile, accounts, deposits, loans, payees, devices, recent sessions and login attempts); account transactions with filters and CSV export; transfer detail with rows and request outcome; card payments of an account, approved and declined, with their attributes; daily close report.
- **Errors:** every response carries `rsp_code` and `rsp_message`; bank-level outcomes also carry `bank_rsp_code` and `bank_rsp_message`. Messages are Korean.
- **Time display:** KST; customers and analysts see business time.

## Architecture and design

### Top-level modules and ownership

The code is organised **by feature** (vertical slices): the Rust server follows vertical-slice / package-by-feature, the React apps follow the Bulletproof React layout, and the generator groups code by persona and scenario.

| Module | Path | Owns | Language |
|---|---|---|---|
| Contracts | `contracts/` | OpenAPI documents for the public, inbound-deposit, ATM, card network, admin and internal interfaces; the log envelope and per-event payload JSON Schemas; code tables | YAML, JSON |
| Bank server | `bank/` | The Rust API server (layout below) | Rust, SQL |
| Web | `web/apps/mobile`, `web/apps/admin`, `web/packages/api-client` | Customer and analyst SPAs; a typed client generated from `contracts/` | TypeScript, React |
| Generator | `generator/` | Personas, scenario engine, seed, backfill and live drivers, truth writer, run manifests | Python |
| Real-time detection | `detect/` | Streaming FDS consumer on Apache Kafka, rule + `ort` (ONNX) inference, `fds_alerts` / `fds_detect` serving, Prometheus metrics (Stage 12+; never imports `bank`, never reads `truth`) | Rust |
| Medallion pipelines | `pipelines/` | On-demand Spark on YARN (PySpark / Spark SQL) medallion & Kimball/AI-ready batch jobs (`bronze` → `silver` → `gold_dw` → `ai_ready`, Stage 11+; read-only on operational stores, may read `truth`, runs in its own on-demand container/venv separate from `ml/`) | Python, SQL |
| Offline ML & MLOps | `ml/` | Offline model training, held-out temporal evaluation, ONNX export for `detect/` (`ort`), and model/snapshot archival (Stage 11+; consumes `ai_ready` Iceberg snapshots in its own on-demand container/venv separate from `pipelines/`) | Python |
| Infra | `infra/compose`, `infra/oracle`, `infra/nginx`, `infra/cloudflare`, `infra/observability`, `infra/lab` | OCI ARM64 Docker Compose stacks (`compose.yml` core + `platform.yml` downstream), Oracle ARM64 image build steps and init scripts, nginx config, tunnel ingress rules, observability config/dashboards; x86-64 Docker-free Terraform + Ansible VMware lab (`infra/lab/`, `win-vmware-lab`) | YAML, shell, HCL |
| Load tests | `loadtest/` | N-1 to N-3 workloads, N-5 ledger and daily-close proof, N-7/N-8 host evidence, and reports | Rust |

**Transfer load test layout**

- `loadtest/` builds and ships a single Rust `saltation-loadtest` executable for native and Compose use. The suite owns synthetic account setup and authentication, scenario selection, pacing and HTTP transfer outcomes, server metrics, Oracle and host evidence, acceptance decisions, and report files. It uses the Bank HTTP contract and read-only Oracle evidence queries as an external test operator. It does not link the Bank crate or reuse its ledger calculations.
- Keep the current CLI commands, options, environment variables, exit codes, and required JSON and Markdown evidence fields compatible. Additive diagnostics may identify dispatch misses by cause. Existing Compose entry points, bind mounts, private endpoints, and the unprivileged runtime remain supported. The Rust CLI owns the full run and needs no Python runtime.
- Preserve the fixed N-1 through N-3 workloads, reproducible actor selection, single-receiver contention, window and drain boundaries, bounded concurrency, and per-attempt request and transaction IDs. The sender counts missed and late dispatches explicitly. Missing slots are never silently replaced. The acceptance thresholds and the conditions for `PASS`, `FAIL`, `INCOMPLETE`, and `EXPLORATORY` remain in force.
- Preserve independent Oracle proof of request outcomes, ledger balances and sequences, duplicate movements, F-21 violations, and completed daily close. Preserve primary-host target binding, cgroup and co-tenant evidence, server-side metric coverage and private handling of Oracle performance captures. Never silently skip a required check or repeat a partially sent workload.
- Before removing the Python suite from runtime delivery, run both implementations against the same isolated Mac mini Bank and Oracle fixture. Compare the 200 TPS N-3 window in both execution orders, run the other scenario entry points, and cover success, typed business rejection, transport uncertainty, ledger inconsistency, and missing host evidence with regression tests. Qualifying the primary OCI host still requires its own prescribed runs and evidence.

**Bank server layout**

`bank/` is a four-package Cargo workspace (`members = ["crates/*"]`, `default-members = ["."]`, resolver 3, single root `Cargo.lock`, workspace-inherited `#![forbid(unsafe_code)]` and Clippy deny lints) that enforces the Service/Core role boundary at compile time while shipping one `bank` composition executable (`SALTATION_ROLE=all|core|service`):

```text
bank/
├── Cargo.toml             # workspace root + `bank` composition package (default member)
├── migrations/            # numbered plain-SQL schema migrations (embedded by `bank-core`)
├── src/
│   ├── main.rs            # config, role selection (All/Core/Service), wiring, listeners
│   ├── app.rs             # role router composition and test-facing AppState wiring
│   └── lib.rs             # composition & test-facing facade re-exports
├── tests/                 # 29 named integration test targets against `bank`
└── crates/
    ├── common/            # `bank-common`: role-neutral Oracle pool/values/sql_stmt!, request context,
    │                      # telemetry, shared API/domain/auth/limit types, readonly clock primitives,
    │                      # and typed Core RPC wire/operation trait contracts (no workspace deps)
    ├── core/              # `bank-core` (-> `bank-common`): private Core RPC router, in-process Core
    │                      # ops implementation, Core feature operations & SQL, `shared::ledger`
    │                      # (sole writer of balances/tx rows/TRANSFER/daily totals), `outbox_relay`
    │                      # (`rdkafka`, `mongodb`), migrations, writable clock & rollover jobs
    └── service/           # `bank-service` (-> `bank-common`): public HTTP router, ingress middleware,
                           # Service feature handlers & SQL (auth, accounts, transfers, inbound, payees,
                           # deposits, loans, mydata, installment, insurance, savings, investment,
                           # pension, atm, cards, admin, internal), outbound HTTP CoreClient,
                           # and `product_movement` orchestration
```

- **Allowed dependency direction:** `bank` → (`bank-service`, `bank-core`, `bank-common`), `bank-service` → `bank-common`, `bank-core` → `bank-common`. `bank-service` and `bank-core` never depend on each other.
- **Unreachable internals:** `bank-service` has zero compile-time dependency on `bank`, `bank-core`, `rdkafka`, `rdkafka-sys`, `mongodb`, `shared::ledger`, `outbox_relay`, migrations, or writable clock/rollover job execution. CI enforces this via `cargo tree` on `bank-service`.
- **Where a new feature goes:** Public HTTP routes, request validation, and Service-side SQL live under `bank/crates/service/src/features/<capability>/`; any ledger posting, Core RPC handler, or rollover job for that capability lives under `bank/crates/core/src/features/<capability>/`; only wire DTOs or operation traits shared across the boundary go in `bank-common`.
- **Combined (`all`) vs split (`core`/`service`) composition:** `bank-service` accepts a required typed Core operations handle rather than a nullable fallback. Root `bank` injects the HTTP `CoreClient` in `Role::Service` and the in-process `bank-core` implementation (sharing the same `Clock` and operation barrier) in `Role::All`.

Each feature folder holds its router/handlers or Core operations, rules, repository and its own `sql/` directory of hand-written Oracle statements.

**Web app layout** (both apps): `src/app/` → `src/features/<feature>/` (`api/`, `components/`, `hooks/`, `types.ts`, `index.ts`) → `src/shared/`. Mobile features: auth, accounts, transfers, payees, deposits, loans. Admin features: auth, customer-lookup, account-transactions, transfer-detail, daily-close.

**Generator layout:** Rust crate `saltation-gen` under `generator/src/` (`app/` CLI and runner, `features/` seeding/normal/atm/bc/cards/behavior/stage6 vertical slices, `shared/` typed Bank HTTP client, MongoDB truth/journal store, personas, planning, and seeding). Base Compose (`generator/Dockerfile`), CI, and lab deployments all build and run the single Rust `saltation-gen` binary; the legacy Python `saltation_gen` package is retired.

**Rust generator candidate on Mac mini and OCI**

- Build one Rust `saltation-gen` executable and a non-root ARM64 candidate image for Compose. Develop and run the first verification on Mac mini. The application entry point wires feature modules for seeding, normal activity, scenario and lookalike planning, and Stage 6 execution. Stage 6 owns backfill, cutover, live scheduling and resume decisions. Shared modules own the typed Bank HTTP boundary, MongoDB truth and run journal access, and common persona and configuration types. Features use shared interfaces without importing sibling features. Each module keeps its implementation private. Automated checks cover dependency direction and OpenAPI conformance.
- Compare the candidate with the pinned Python generator in the same isolated, task-owned Mac mini environment. Use the same Bank, Oracle and MongoDB images, fresh equivalent synthetic state and the same seed, clock and workload inputs. Keep the public CLI commands, arguments, defaults, environment and exit behavior compatible. Compare planned identities, subjects, scenario counts, schedule and checkpoint digests, outbound requests, terminal outcomes and run manifests. Preserve request context, retry identifiers, maintenance-window handling and outbox hysteresis.
- Preserve the MongoDB truth document and journal contracts, including journaled pre-label writes before HTTP, account and customer subject scope, and records for two-subject operations. Test exclusive ownership, stale-owner fencing, interrupted writes, partial work, and recovery after a lost acknowledgement during backfill-to-live cutover. Use a single implementation per run. A candidate rejects incompatible journals before claiming ownership, changing the fixture clock or sending workload requests. The generator uses the existing Bank HTTP contracts and connects only to MongoDB `truth` for persistence.
- Exercise the existing B/C, cards, normal behavior, Stage 6 scenario and lifecycle proofs on Mac mini with the real Bank and MongoDB and independent Bank-side verification. Run the Rust candidate through its non-root Compose entry point and capture elapsed time and resource evidence.
- After the Mac mini proofs pass, verify the same candidate image on OCI ARM64 in a dedicated Compose project with isolated synthetic data and a separate business clock. Confirm that representative backfill and live activity, run manifests, truth reconciliation and restart recovery agree with the Mac mini proof. Record throughput, container CPU, peak memory, health and restarts under the OCI host constraints.

**Default generator for fresh OCI runs**

- Qualify one digest-pinned Rust image on OCI ARM64 before selecting it by default for fresh synthetic runs. Use isolated Oracle and MongoDB volumes, a dedicated Bank clock and loopback-only fixture listeners. Use the regular OCI service topology and effective resource ceilings, including the co-hosted observability and edge services in the N-7 budget.
- Before selecting the default, cold-provision 20,000 customers and complete nine consecutive simulated business days of backfill with normal activity enabled and representative scenario quotas sized for that window. Use N-6 security settings. Record provisioning time and backfill throughput separately. Verify that all nine dates close, the seven-day normal-operation journal retention boundary is crossed, and the retained checkpoints and truth reconcile with Bank evidence. Apply N-5 and require zero unexpected declines in required scenarios or unresolved operations, all planned scenario credits, and a drained outbox.
- Keep independent fault-injection evidence for cutover recovery, owner fencing and outbox backpressure.
- During provisioning and the nine-day backfill, record per-container resource use, host headroom, health, lifecycle events and outbox lag. Fail on an unexpected restart, OOM kill, health loss, missed required work, sustained outbox backlog growth or failure to drain.
- Keep one implementation per run. Continue existing Python runs with their original implementation and journal. Keep Python available for new runs if the OCI default is rolled back. The native x86-64 lab retains Python delivery.

### Dependency direction

- Inside each app: `app` → `features` → `shared`, one way only. A feature never imports another feature; shared needs move to `shared`. `shared` never imports `features`. Cross-feature effects go through `shared` (ledger, outbox, rollover registry).
- `web` and `generator` use the bank only through `contracts/` interfaces. The generator reads and writes only the `truth` database; it never connects to Oracle or `bank_logs`. The bank never reads or writes `truth`.
- **Where new features go:** a new banking capability belongs under `bank/crates/service/src/features/<capability>/` (public handlers), `bank/crates/core/src/features/<capability>/` (ledger/Core operations), and `bank/crates/common/` (shared wire contracts), with its interface first added to `contracts/`; a new screen is a new folder under the app's `src/features/`. Real-time detection is a top-level Rust module (`detect/`) consuming canonical `saltation.log/1` events from Apache Kafka (and read-only Oracle views where needed) without importing `bank` or ever reading `truth`. Offline medallion data modeling lives in a top-level module (`pipelines/`) running Spark on YARN against the Apache Iceberg lakehouse and reading operational/`truth` stores read-only, while offline ML training, ONNX export, and model archival live in a separate top-level module (`ml/`) consuming `ai_ready` Iceberg snapshots in its own container/environment.

### Streaming, lakehouse, and FDS/MLOps architecture (Stages 9–12)

Both environments use the same streaming, lakehouse, and compute contracts. OCI ARM64 deploys with Docker Compose (`infra/compose/`), and the x86-64 VMware lab deploys natively with Terraform + Ansible (`infra/lab/`).

| Role | Component | Responsibility |
|---|---|---|
| Event streaming | Apache Kafka (KRaft) | Accepts all F-35 events from the Rust outbox relay. Bronze ingestion and real-time detection consume independently. |
| Distributed storage | Apache Hadoop HDFS | Persists Iceberg files and ingestion checkpoints. Replication and placement follow the deployment topology. |
| Lakehouse catalog | Apache Iceberg catalog for the HDFS warehouse | Commits snapshots atomically and exposes the same table identities and snapshots to ingestion, Spark, and ML. |
| Distributed compute | Apache Spark on Hadoop YARN | Runs PySpark and Spark SQL using YARN ResourceManager and NodeManager. On-demand medallion jobs run during the F-27a maintenance window or while the load drivers are idle. |
| Real-time FDS (`detect/`) | Rust Kafka consumer with `ort` (ONNX Runtime) | Reads the live stream asynchronously, performs rule and model inference, and writes alerts and Prometheus metrics. |
| Auxiliary stores and archives | MongoDB for isolated truth and alerts, with OCI Autonomous JSON DB subject to compatibility verification. HDFS or local archive on x86-64 and optional OCI Object Storage on OCI. | Holds isolated operational data, versioned ONNX artifacts, and curated snapshot backups. |

- **Database vs. columnar boundary:** The Oracle ledger, real-time alerts, and isolated ground truth stay in databases. Medallion tables, the Kimball star schema, and ML training datasets live in Iceberg on HDFS. Real-time inference consumes Kafka directly.
- **Iceberg namespaces**
  - `bronze` (`raw_bank_events`) stores immutable `saltation.log/1` JSON. The ingestion job must resume from durable Kafka offset state and handle replay by event ID. The bank publishes the canonical event envelope and the ingestion job owns the Bronze schema.
  - `silver` (`clean_transactions`, `clean_auth_events`): deduplicated by `event_id`, typed against `contracts/schemas/event-payloads.schema.json`, normalized on `occurred_at` business time.
  - `gold_dw` (Kimball Star Schema): `fct_transactions`, SCD Type 2 `dim_customer` and `dim_account`, `dim_channel`, `dim_datetime` (KST business time).
  - `ai_ready` (wide OBT): built via point-in-time joins (`fct.event_time >= dim.valid_from AND fct.event_time < dim.valid_to` to prevent leakage), rolling velocity/channel-switch windows, offline `truth` label join, temporal `train`/`val`/`test` split by business date, and Iceberg Snapshot ID recorded alongside trained ONNX model metadata.
- These boundaries are enforced by automated import checks for the bank, the web apps and the generator (registered by the plan).

### Runtime topology

```text
browser ─HTTPS─▶ Cloudflare (TLS, Workers VPC) ─tunnel─▶ nginx: mobile web, admin web (static only)
business clients ─HTTPS─▶ Cloudflare ─tunnel─▶ bank:8080 (business routes; /internal/** denied)
generator ─HTTP─▶ bank:8080 (business and protected control routes)
bank (SALTATION_ROLE=service) ─private Core RPC─▶ bank-core:8082 (core-owned operations)
bank ─▶ Oracle (structured data, outbox) ─ relay ─▶ MongoDB bank_logs (business events)
                                         └ relay ─▶ Kafka ─▶ Bronze ingestion ─▶ Iceberg on HDFS
                                                        └──▶ Rust detect/
Spark on YARN ─▶ Iceberg medallion and AI-ready snapshots ─▶ ML/ONNX
bank ─ app.log ─▶ Alloy ─▶ Loki ─▶ Grafana;  bank metrics listener ─▶ Prometheus ─▶ Grafana
generator ─▶ MongoDB truth database (same instance, separate user)
```

**Bank listeners**

| Listener | Network | Routes | Context |
|---|---|---|---|
| Service (8080) | `edge`, `internal` | Mobile `/v2.0/**`, deposits, loans, inbound deposit, ATM, card payments, OAuth token and revoke, admin, protected `/internal/v1/**` | Logical listener and human flag follow token verification below |
| Core RPC (8082, bank-core) | private | Core-owned operations | Service-owned reads stay with the service |
| Metrics (9100) | `obs` | `/metrics` | — |

On :8080, customer JWTs, scoped OAuth credentials issued at `/oauth/2.0/token` (card payments: `card`, inbound deposits: `oob`), ATM terminal authentication and admin authentication apply independently of both ingress tokens.

Bank-core retains its separate private metrics listener. The service has no :8081 listener.

**Compose services**

| Service | Image | Networks |
|---|---|---|
| `oracle` | locally built Oracle Database 19c EE | `data` |
| `mongo` | official MongoDB, `--auth`; databases `bank_logs` and `truth`, each with its own user | `data` |
| `bank` | built from `bank/`; HTTP listeners above; `app.log` on the `applogs` volume | `data`, `edge`, `internal`, `obs` |
| `web` | nginx serving the two SPAs; no API proxying | `edge` |
| `cloudflared` | tunnel connector; ingress allow-list: `web`, and the bank service listener | `edge` |
| `generator` | built from `generator/` | `internal`, `data` |
| `alloy` | tails `app.log` (read-only volume mount) | `obs` |
| `loki`, `prometheus`, `grafana` | official images | `obs` |

- Two log streams: business events (F-35) go to MongoDB `bank_logs` as product data; operational logs (N-12) go to Loki for monitoring. Both carry request ID and session ID. Access and application events required by the intent are business events in `bank_logs` (`request.completed`, authentication events).
- TLS is terminated by Cloudflare. Public ingress is restricted to `web` (`:8088`) and the bank service listener (`:8080`); `/admin/v1/**` and the admin web origin are behind Cloudflare Access. No sensitive Saltation port is exposed on a non-loopback host interface or attached to Cloudflare tunnel ingress without an owner-approved security/behavior change.
- Host-local loopback topology: Compose publishes operator, qualification, and local-testing ports on IPv4 loopback (`127.0.0.1`) only, each overridable via `*_PUBLISH` environment variables: `web` (`:8088`), `bank` service (`:8080`), `bank` metrics (`:9100`), `oracle` (`:1521`), `mongo` (`:27017`), and `grafana` (`:3000`, reached remotely through an SSH tunnel).
- Local and CI profiles: the `local` profile omits `cloudflared` and serves `web` and the bank service listener on localhost over plain HTTP (with local origins in `SALTATION_CORS_ORIGINS` only in that profile); CI sets `*_PUBLISH=127.0.0.1:` to allocate collision-free ephemeral loopback ports on shared hosts.

### Data access: plain Oracle SQL, no ORM

- No ORM and no query builder. Every statement is hand-written Oracle SQL in its own file under the owning feature's `sql/` directory (shared ledger statements under `shared/ledger/sql/`), embedded at compile time, executed through the pure-Rust `oracledb` crate with bind variables only; SQL is never assembled from strings.
- Each SQL file starts with a comment giving the statement name, purpose and expected access path, so the exact query can be read in the repository and checked with `EXPLAIN PLAN`.
- Schema changes are numbered SQL migration files under `bank/migrations/`, recorded in a migration history table.
- Credential values (passwords, PINs, codes, tokens and their hashes) are never logged.

### Money operation processing (one Oracle transaction)

1. Read business time once; pass the clock barrier.
2. Insert the request into `TRANSACTION_REQUEST` with idempotency scope, key and request hash. On a unique-constraint conflict, wait for the other transaction, then return its stored result if the hash matches, or reject if it differs.
3. Lock every in-bank account involved, in ascending account-ID order, with `SELECT ... FOR UPDATE`; lock their `DAILY_ACCOUNT_TOTAL` rows for the business date.
4. Validate status, ownership, balance and limits.
5. Through the shared ledger: insert `TRANSFER` and transaction rows, update balances, daily totals and last-activity time; status change if dormant.
6. Insert outbox events; update the request outcome; commit. A business rejection records the outcome and its outbox event with no ledger effect and commits.

## Interfaces, data, and dependencies

### Public interface (Open Banking-shaped)

Paths, field names, types and lengths follow KFTC v3.3.6 where an equivalent exists. Saltation acts as hub and provider bank at once, with a synthetic `bank_code_std` recorded in `contracts/codes`. Requests may carry `X-Request-Id`; the bank generates one when absent and returns it in every response.

| Function | Method and path | Notes |
|---|---|---|
| Login (ext) | `POST /v2.0/ext/auth/login` | phone, password, device ID → `access_token`, `expires_in`, `scope`, `user_seq_no` |
| Password reset (ext) | `POST /v2.0/ext/auth/password_reset/request`, `POST /v2.0/ext/auth/password_reset/confirm` | F-5 |
| Logout | `POST /oauth/2.0/revoke` | |
| User info | `GET /v2.0/user/me` | accounts with `fintech_use_num`, `account_num_masked` |
| Account list | `GET /v2.0/account/list` | demand, term and loan accounts with `account_type` |
| Balance | `GET /v2.0/account/balance/fin_num` | `balance_amt`, `available_amt`, `account_type`, `product_name`, `maturity_date` |
| Transaction history | `GET /v2.0/account/transaction_list/fin_num` | `inquiry_type`, `inquiry_base`, `from_date`, `to_date`, `sort_order`, `befor_inquiry_trace_info`; rows `tran_date`, `tran_time`, `inout_type` (입금/출금/지급/기타), `tran_type`, `print_content`, `tran_amt`, `after_balance_amt`, `branch_name` |
| Recipient inquiry | `POST /v2.0/inquiry/receive` | |
| Transfer | `POST /v2.0/transfer/withdraw/fin_num` | `bank_tran_id`, `fintech_use_num`, `tran_amt`, `wd_print_content`, `recv_client_bank_code`, `recv_client_account_num`, `recv_client_name`, `transfer_purpose` = `TR`; completes to the recipient in one call |
| Inbound deposit | `POST /v2.0/transfer/deposit/fin_num` | counterparty client, scope `oob`; `req_list` with one item |
| Transfer result | `POST /v2.0/transfer/result` | by original `bank_tran_id` and date |
| Payees (ext) | `GET/POST/DELETE /v2.0/ext/payees` | |
| Products (ext) | `GET /v2.0/ext/products` | |
| Term deposits (ext) | `POST /v2.0/ext/deposits`, `GET /v2.0/ext/deposits/{id}`, `POST /v2.0/ext/deposits/{id}/close` | |
| Loans (ext) | `POST /v2.0/ext/loans`, `GET /v2.0/ext/loans/{id}`, `POST /v2.0/ext/loans/{id}/repay` | |

Common response envelope: `api_tran_id` aNS(40), `api_tran_dtm` N(17), `rsp_code` AN(5), `rsp_message` AH(300), and for bank-level outcomes `bank_tran_id`, `bank_tran_date`, `bank_code_tran`, `bank_rsp_code` AN(3), `bank_rsp_message`; plus `request_id`. `AH(n)` lengths are validated as characters. Request and response schemas, and the response code table, are defined in `contracts/`.

### ATM interface

Public exposure requires a terminal-bound credential. Authenticate the claimed terminal before checking the customer PIN. Failure before terminal authentication consumes no customer PIN attempt. Bind each session to the authenticated terminal and require the same authenticated terminal for every session operation. Neither ingress token grants terminal authority. Migration 0024 adds nullable credential_hash, status and revoked_at. Existing terminals fail closed until provisioned through `POST /internal/v1/seed/atm_terminals`. Idempotent re-seeding provisions or rotates the credential on the same terminal row and invalidates the old credential. Require the terminal credential before PIN verification on session creation. Reauthenticate and verify session ownership on every balance inquiry, cash deposit, cash withdrawal and session end.

`POST /atm/v1/session` (terminal ID, account number, PIN) → ATM session token; `POST /atm/v1/cash/withdraw`, `POST /atm/v1/cash/deposit` (idempotency key per terminal), `GET /atm/v1/balance`, `POST /atm/v1/session/end`.

### Card network interface

`POST /card/v1/authorize` (card network client, scope `card`): `idempotency_key`, `card_no`, `amount`, `currency` (`KRW`, `USD`, `EUR`, `JPY`, `CNY`), `merchant_name`, `mcc`, `country`, `entry_mode`, `latitude`, `longitude` → approved or declined with a response code, the KRW amount and `request_id`. Amounts are JSON strings of integers; coordinates are JSON strings of decimal degrees with at most 6 decimal places.

### Admin interface (service listener, behind Cloudflare Access)

`POST /admin/v1/login`, then read-only endpoints backing F-39.

### Internal interface

One protected router gates every `/internal/v1/**` handler, including seed, clock, outbox, card seed, simulated SMS lookup, analyst seed and deposit identity lookup.

`POST /internal/v1/seed/{customers,accounts,cards,atm_terminals,counterparty_clients,counterparties,analysts}`; `GET /internal/v1/sms/{phone}` (latest reset code); `GET /internal/v1/clock`; `POST /internal/v1/clock/set`, `/clock/advance` (backfill only); `POST /internal/v1/mode/live`.

### Simulated context headers

Before constructing RequestContext, verify each supplied credential independently in constant time against its configured secret. Reject equal non-blank SALTATION_SIM_TOKEN and SALTATION_INTERNAL_TOKEN at startup. Allow both blank or unset, disabling each capability independently. Strip both secret headers before downstream logging or forwarding. An unset or blank secret or a missing, blank, invalid or duplicate header fails verification for that credential.

| Valid X-Sim-Token (SALTATION_SIM_TOKEN) | Valid X-Internal-Token (SALTATION_INTERNAL_TOKEN) | Persisted listener / human | Protected control router |
|---|---|---|---|
| No | No | PUBLIC / true | 403 |
| Yes | No | GENERATOR / false | 403 |
| No | Yes | PUBLIC / true | admitted |
| Yes | Yes | GENERATOR / false | admitted |

Only valid simulation credentials enable `X-Sim-Ip`, `X-Sim-Region` (ISO 3166-2 or foreign country code) and `X-Sim-Device` plus the generator correlation ULID in `X-Request-Id`. Otherwise silently ignore simulated context. Accept `CF-Connecting-IP` and `CF-IPCountry` only from a trusted proxy that replaces client-supplied values. For direct traffic use the peer IP and unknown country. Oracle tables store uppercase 'PUBLIC'/'GENERATOR'. Event-envelope JSON uses lowercase "public"/"generator" per `contracts/schemas/log-envelope.schema.json`. Both derive listener and human from the single resolved RequestContext.

### Future detection contract (not implemented in `product-init`)

`GET /v2.0/inquiry/fds_detect` following KFTC fields (`detect_time`, `policy_rule`, account, `tran_amt`, `recv_client_bank_code`, `recv_client_account_num`, `doubt_grade_code` A to D), served from an alert table written only by the detector. It never reads ground truth and never gates a transaction.

### Oracle logical data model

Korean logical names follow the MyData-based model; physical names are English. Surrogate numeric keys; natural identifiers are unique constraints. Business time columns have no default.

| Logical (physical) | Key attributes |
|---|---|
| 고객 (`CUSTOMER`) | `customer_id`; `customer_no` unique, `ci_hash`, name, phone unique, address, customer type |
| 고객인증 (`CUSTOMER_CREDENTIAL`) | customer; password hash, failed count, locked until, password changed at |
| 기기 (`DEVICE`) | customer, device ID, first seen, last seen |
| 인증세션 (`AUTH_SESSION`) | session ID, customer, device, listener, human flag, IP, region, started, last seen, ended, end reason |
| 로그인시도 (`LOGIN_ATTEMPT`) | phone, customer (nullable), outcome, device, IP, region, request ID, business time |
| 비밀번호재설정 (`PASSWORD_RESET`) | customer, code hash, issued, expires, used |
| 문자발송함 (`SMS_OUTBOX`) | phone, message, business time |
| 분석가 (`ANALYST`) | analyst ID, name, password hash |
| 기관 (`INSTITUTION`) | `institution_code` (bank_code_std), name, type |
| 이용기관 (`COUNTERPARTY_CLIENT`) | client ID, secret hash, institution code, scope (`oob` or `card`) |
| 외부거래처 (`COUNTERPARTY`) | counterparty ID, type (employer, merchant, individual), industry code, institution code, account number, name |
| 상품 (`PRODUCT`), 상품조건버전 (`PRODUCT_TERMS`) | product type (demand, term, loan), terms version |
| 통합계좌 (`ACCOUNT`) | `account_id`; `account_no` unique, customer, product terms, subtype, status, opened at, last customer activity at, balance (held or owed), next sequence |
| 계좌상태이력 (`ACCOUNT_STATUS_HISTORY`) | account, from, to, reason, business time |
| ATM인증 (`ATM_CREDENTIAL`) | account, PIN hash, failed count, locked until |
| 수신계좌상세 (`DEPOSIT_DETAIL`) | term account; linked account, principal, maturity date, closed at, close type |
| 대출계좌상세 (`LOAN_DETAIL`) | loan account; linked account, principal, disbursed at, maturity date |
| 핀테크이용번호 (`FINTECH_ACCOUNT`) | `fintech_use_num` unique, account, `user_seq_no` |
| 토큰 (`ACCESS_TOKEN`) | token hash, subject (customer, client, analyst), scope, session, expires |
| 수취인 (`PAYEE`) | customer, bank code, account number, holder name, alias, registered at, channel, session, deleted at |
| 자동화기기 (`ATM_TERMINAL`) | terminal ID, region code, location, latitude, longitude |
| 체크카드 (`CARD`) | card ID; card number unique, account, status, issued at |
| 카드승인 (`CARD_AUTHORIZATION`) | request; card (null when unknown), card number as sent, KRW amount, currency, original amount, merchant name, merchant category code, country, entry mode, latitude and longitude (null when online) |
| ATM세션 (`ATM_SESSION`) | ATM session ID, terminal, account, started, ended, request ID |
| 거래요청 (`TRANSACTION_REQUEST`) | `request_id` (generator or bank ULID); type, channel, listener, idempotency scope and key (unique), request hash, `bank_tran_id`, status, rsp_code, bank_rsp_code, session, device, terminal, IP, region, business time, system time |
| 이체 (`TRANSFER`) | transfer ID, kind, request, `bank_tran_id`, amount, debit row, credit row, business time |
| 수신거래/대출거래 (`ACCOUNT_TRANSACTION`) | `tran_id`; account, account sequence, signed amount, balance after, `inout_type`, `tran_type`, `print_content`, counterparty bank code, account number and name (nullable), channel, terminal, request ID, transfer, reversal of, business date and time, system time |
| 일계좌합계 (`DAILY_ACCOUNT_TOTAL`) | account, business date; transfer out, cash in, cash out |
| 일마감 (`DAILY_CLOSE`) | account, business date, opening balance, closing balance, verified, mismatch detail |
| 시뮬레이션시계 (`SIM_CLOCK`) | mode, business time, last advanced at |
| 이벤트발행함 (`OUTBOX`) | event ID, event JSON, created system time, delivered at |
| 공통코드 (`CODE`), 코드매핑 (`CODE_MAP`) | internal codes and their Open Banking and MyData mappings (`inout_type`, `tran_type`, `account_type`, response codes) |

Indexes support the access paths: transaction rows by (account, business date, account sequence); requests by idempotency scope and key and by request ID; login attempts by phone and time; sessions by customer; payees by customer; cards by card number and by account; outbox by delivered state.

### Log envelope (portable across MongoDB `bank_logs`, Apache Kafka, and Apache Iceberg)

```json
{
  "schema": "saltation.log/1",
  "event_id": "01J...(ULID)",
  "event_type": "login.failed",
  "occurred_at": "2026-01-03T09:12:44.120+09:00",
  "recorded_at": "2026-11-12T03:00:01.004Z",
  "request_id": "01J...", "session_id": null, "device_id": "d-...",
  "customer_no": "C000012345", "account_no": null,
  "channel": "MOBILE", "listener": "generator",
  "ip": "203.0.113.10", "region": "KR-11",
  "outcome": "rejected", "rsp_code": "O0001", "bank_rsp_code": null,
  "human": false,
  "payload": {}
}
```

No ObjectId, BSON Date or Decimal128 in the envelope or payload; `_id` equals `event_id`. Bank-originated events have `request_id` null and `channel` `SYSTEM`.

### Truth store (MongoDB `truth` database)

`labels`: `{request_id, subject_type, subject_id, label, scenario, scenario_instance_id, run_id}`, unique on (`request_id`, `subject_type`, `subject_id`); `subject_type` is `account` or `customer`; `label` is `normal`, `lookalike` or `A`..`G`. `runs`: run manifest with seed, population, amplification factor, scenario counts, code version and clock range.

### Dependencies

Rust (axum, tokio, Oracle's pure-Rust `oracledb` driver, which needs no Oracle Client libraries, the MongoDB Rust driver, an Argon2 library, a Prometheus exporter), Oracle Database 19c EE (owner-built image), MongoDB, Node.js and pnpm, React and TypeScript, Python 3 with httpx and asyncio, nginx, Cloudflare Tunnel with Cloudflare Workers VPC and Cloudflare Access, Grafana Alloy, Loki, Prometheus, Grafana, Apache Kafka, Apache Hadoop (HDFS and YARN), Apache Spark, and Apache Iceberg.

## Security, privacy, and policy constraints

- Synthetic data only; `ci_hash` hashes synthetic data. No resident registration numbers in any form.
- Passwords, PINs and reset codes are stored as Argon2id hashes; tokens and client secrets are stored hashed. None is logged.
- The truth store is the `truth` database in the same MongoDB instance. The bank's MongoDB user is granted only `bank_logs`; the generator's MongoDB user is granted only `truth`. The generator has no Oracle credentials.
- Card numbers are synthetic, with a prefix no real issuer uses, and are stored and logged in full; no real card data is ever accepted.
- The deployed worker `infra/cloudflare/workers/sal-api.js` returns 404 for `/internal/**` before forwarding, even with a valid `X-Internal-Token`. Strip client CF-Connecting-IP and CF-IPCountry and replace them only with Cloudflare-provided IP and country. Without an authenticated trusted proxy marker, direct bank requests ignore client CF-* headers and use peer IP and null region for human traffic. Edge and tunnel rules deny `/internal/**` even with valid credentials. Metrics and Core RPC remain private. Public ATM routing requires terminal authentication as specified above.
- Negative tests cover edge denial of internal routes and metrics, both credential failure paths and terminal authentication before PIN accounting. The bank MongoDB user is denied on `truth` and the generator user is denied on `bank_logs`.
- Secrets come from an untracked `.env`; no secret is committed.
- Oracle binaries and the KFTC specification PDF are never committed. Oracle use is limited to development and demonstration of this personal portfolio project, subject to the owner's license check at download.

## Risks and concerns

- **Oracle 19c EE on ARM64:** build time, image size, memory on a shared host, no patches without support.
- **Oracle Rust driver maturity:** `oracledb` is a pre-release (beta) maintained by Oracle; its version is pinned exactly and upgraded only by a change whose proof re-runs the Oracle integration suite. It has no pool acquire timeout and returns `TIMESTAMP WITH TIME ZONE` values without their stored offset, so the bank keeps its own session pool with a bounded wait and runs every session at `+09:00`.
- **Backfill throughput** over HTTP with Argon2 login hashing within the OCI N-7 budget of 4 vCPU (N-4, N-6, N-7).
- **Outbox relay throughput** must exceed the backfill event rate (N-4); otherwise backpressure slows the backfill (F-36a).
- **NOARCHIVELOG** means no point-in-time recovery; the data can be regenerated by the generator from its seed.
- **Partitioning license** uncertain (N-13).
- **Open Banking fidelity:** the KFTC portal and PDF differ on `inout_type` values; v3.3.6 (PDF) is pinned.
- **MyData code values** not yet verified against the official standard.
- **Scenario realism** relies on assumptions where no statistics exist (A, D, E, F); documented in generator config.
- **Kafka delivery and replay:** verify the relay retries after a partial dual-sink failure and that a restarted Bronze job recovers from durable offsets without missing events or storing duplicate event IDs. Reconcile event IDs and raw payloads across MongoDB, Kafka, and Bronze before cutover.
- **HDFS, YARN, and Iceberg compatibility:** verify native ARM64 artifacts, Spark driver and executor execution on YARN, durable HDFS checkpoints, Iceberg `MERGE INTO` and point-in-time joins, and ML readback of the exact published snapshot. Validate YARN allocations and container ceilings together during OCI sizing.
- **OCI Autonomous JSON DB MongoDB API:** compatibility with `generator` (`WriteConcern(j=True)`, `bulk_write`, `$group`, `retryWrites=false`) and `fds_alerts` must be verified against an OCI AJD instance before migrating `truth` off local MongoDB on OCI.

## Delivery

The stages below describe the target architecture. Existing implementation and verification records are retained in their change packets. For the downstream migration, validate the OCI deployment first and carry the same event and snapshot checks into the x86-64 lab. Each change's plan states which acceptance criteria below it proves; the data foundation is complete when all of them hold. UI work starts only after the API server is developed: stages 2 to 5 change no web app, and stage 7 builds the screens on the finished interfaces. The stage-1 mobile flow stays as it is until then; contract changes before stage 7 only add to what it uses.

| Stage | Change | Delivers |
|---|---|---|
| 1 | `product-init` | Establishes this intent and specification as the baseline, and a walking skeleton: repository layout and registered checks; Compose stack (`local` profile) with Oracle, MongoDB, bank, nginx, Alloy, Loki, Prometheus and Grafana; migrations for customers, credentials, sessions, login attempts, accounts, transaction requests, transfers, transaction rows, daily totals, clock and outbox; login, balance, transaction history and in-bank transfer; outbox relay; `app.log` and metrics; seeding of customers and demand accounts; a minimal mobile web flow (login, balance, history, transfer); a generator that seeds and drives normal transfers |
| 2 | ledger and products (API server) | payees, recipient inquiry, limits, inbound deposits, term deposits, loans, password reset, devices, simulated clock modes and day rollover, daily close |
| 3 | ATM channel (API server) | ATM interface, terminals with coordinates, PIN credentials and sessions |
| 4 | card channel (API server) | debit cards, card network client, card payments with fixed-rate conversion and merchant attributes |
| 5 | admin interface (API server) | analyst login and the read-only endpoints behind every F-39 lookup |
| 6 | generator scenarios | personas, scenarios A to G, lookalikes, truth labels, backfill and live drivers, run manifests |
| 7 | web UI | the mobile screens of F-38 that stage 1 did not build (password reset, payees, recipient inquiry in the transfer flow, products, term deposits, loans); the admin web app with every F-39 lookup |
| 8 | operations | Cloudflare tunnel exposure and negative tests, Grafana dashboards, retention, load tests and the extended generator milestone |
| 9 | streaming hub | Apache Kafka deployment and Phase 1 Dual-Sink relay in `bank` (MongoDB + Kafka) |
| 10 | lakehouse foundation | Hadoop HDFS, Iceberg catalog, and Kafka ingestion into `bronze.raw_bank_events` |
| 11 | medallion & AI-ready modeling | `pipelines/` on-demand Spark on YARN jobs (`bronze` → `silver` → `gold_dw` Kimball Star Schema → `ai_ready` point-in-time OBT) + `ml/` offline ML training to ONNX + model/snapshot archival (separate on-demand containers/venvs) |
| 12 | real-time FDS | `detect/` Kafka consumer + `ort` ONNX inference, `fds_alerts` / `GET /v2.0/inquiry/fds_detect`, admin web alert review UI, and OCI Autonomous JSON DB isolation (if verified) |
| 13 | x86-64 deployment | Terraform + Ansible deployment and validation of the same Kafka, HDFS, Iceberg, and Spark on YARN stack in the native VMware lab |

## Acceptance criteria

The data foundation is accepted when:

1. `docker compose up` on the development host starts every service, and all health checks report healthy within 10 minutes (N-11).
2. The generator seeds 20,000 customers and backfills nine consecutive business days under the fresh OCI run criteria. N-8 holds throughout.
3. The run manifest shows every persona type active, fulfillment of the declared backfill scenario quotas, and the configured amplification.
4. For every scenario instance, the scenario matrix's required records exist in Oracle, and the corresponding events exist in `bank_logs`, including rejected attempts; every card payment carries its merchant name, category, country, currency, original amount and, in person, coordinates.
5. Every generator request ID with a label has, for each labelled subject, exactly one label, and every non-human request in Oracle has labels for all its subjects (with the F-34 `term_open` payer-only pre-label rule); B-to-C transfers carry B for the sender's account and C for the receiver's account; human sessions have no labels.
6. Daily close reports zero mismatches for every business date of the run, and N-5 holds.
7. Transfer load tests meet N-1, N-2 and N-3; their reports are stored as evidence.
8. In the mobile web app a person can sign in, reset the password, view balances and history, manage payees, transfer, open and early-close a term deposit, and take and repay a loan; in the admin web app an analyst can perform every F-39 lookup.
9. For backfilled records `occurred_at` lies within the backfill clock range and `recorded_at` within the run's wall-clock window; no business time column was set from wall-clock time.
10. At the end of the run the outbox is drained (zero undelivered events after the generator stops), every Oracle request has its events in `bank_logs`, and a test that stops MongoDB during backfill shows the generator pausing, the outbox staying under 4 GB, and full delivery after MongoDB returns (F-36, F-36a).
11. Grafana shows `app.log` lines from Loki and bank metrics from Prometheus, including N-1 percentiles and outbox lag.
12. The negative tests in Security pass.
13. Saltation's disk use stays within N-9; all images build for arm64 and amd64 (Oracle from documented steps).

## Extended generator milestone

On OCI, seed 20,000 customers, backfill 365 business days within 48 hours under N-4, then run live continuously for 24 hours without manual intervention. Use default amplification and verify the scenario matrix's yearly and live counts, N-5 ledger correctness, N-7 resource budget, N-8 container stability and outbox reconciliation across the full run. Track the milestone independently of data-foundation acceptance and default selection for fresh OCI runs.

## Open questions

- MyData standard API document (bank sector): obtain the official version and pin `account_type`, transaction type and status codes in `contracts/codes`.
- Synthetic `bank_code_std` values for Saltation and for simulated external banks.
- Whether Oracle Partitioning is permitted by the license shown at download.
- Domain names for the web and API origins, and whether Saltation shares the host's existing `cloudflared` connector or runs its own.
