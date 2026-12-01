# Account balance core review

Reviewed implementation commit `69b24469912cd73af1776f704d4c0c0d6e758ae5` against `REVIEW.md`, the baseline and the approved plan.

The handler remains responsible for the inquiry scope check, request validation, public response and outcome annotation. The private core owns the same customer-scoped Oracle query and the available amount rule. The SQL, response contract and schema are byte-for-byte unchanged.

The independent review confirmed that the diff preserves account ownership, error order, response fields, amount rules, query telemetry and outcome annotation. Its outstanding verification finding was resolved by the focused and full runs below.

- `scripts/dev/ci-rust.sh clippy` passed. See `.evidence/mac-verification/clippy.log`.
- `scripts/dev/it-oracle.sh accounts` passed all six tests on the Mac mini. See `.evidence/mac-verification/accounts.log`. The initial cold-schema run passed the functional tests but lacked Oracle diagnostic view grants for three query-plan tests. The standard harness reset initialized the test-only grants and the rerun passed all six. See `.evidence/mac-verification/accounts-initial-schema.log`.
- `scripts/oracle_pr_route.py --local-change service-core-balance-boundary` classified the implementation as `full`. `scripts/repo.py verify --change service-core-balance-boundary --full` passed all 29 checks. See `.evidence/20261201T075234874361Z/evidence.json`.
- Mac runs used the dedicated `saltation-it-service-core-balance` project and temporary local subnet and build overrides. Cargo ran serially with one build job. The test harness stopped its containers and retained the test volumes.

No substantive implementation findings remain.
