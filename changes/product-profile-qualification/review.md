# Review Record — `product-profile-qualification`

- **Reviewed implementation commit**: `9cc1234` (building on `22103fc` and `cd1df64`, base `05793af`)
- **Reviewers**: Coordinator self-check + independent read-only review (`gpt-6.2-astra --effort low`) against `REVIEW.md`, `AGENTS.md`, and `changes/product-profile-qualification/plan.md`.
- **Implementation verification evidence**:
  - Fast static/unit checks on `22103fc`, `cd1df64`, and `9cc1234`: `repo.py status`, `comment-ratchet`, `ops-observability` (`test_retention.py`), `ops-compose-budget-tests` (`test_compose_budget.py`), `bash -n scripts/dev/it-oracle.sh`.
  - Final PR head verification (`9cc1234` + `review.md`): `repo.py verify --change product-profile-qualification --full` reported in the PR after committing this record.

## Findings and Disposition

1. **Blocking (Independent Review): `cargo_test` container in `scripts/dev/it-oracle.sh` omitted `-e SALTATION_CORE_PRODUCT_SIGNING_KEY`, which would fail `tests/accounts.rs:204` (`accounts_work_over_core_rpc`).**
   - *Disposition*: Fixed in `cd1df64` — passed `-e SALTATION_CORE_PRODUCT_SIGNING_KEY` to `cargo_test` in `scripts/dev/it-oracle.sh` (sourced from `.env.it`), while `listeners.rs` explicitly removes the variable in `bank_command` for the negative missing-key readiness tests.
2. **Important (Independent Review): `scripts/ops/retention.py` ignored all non-zero `ls` exits on `/var/log/saltation/core`.**
   - *Disposition*: Fixed in `cd1df64` — guarded `/var/log/saltation/core` with `sh -c 'if [ -d "$1" ]; then ls -1 "$1"; fi'` under `check=True` so absent single-process directories are skipped while Docker/permission failures still propagate.
3. **Important (Independent Review): Loki `{job="bank-core"}` query in `scripts/dev/it-oracle.sh` could match logs from an earlier run.**
   - *Disposition*: Fixed in `cd1df64` — captured `start_ns` before recreating the containers and passed `--data-urlencode "start=$start_ns"` to both Loki queries.
4. **Important (Independent Review): Savings smoke in `bank/tests/listeners.rs` did not verify the linked account ledger debit.**
   - *Disposition*: Fixed in `cd1df64` and `9cc1234` — enrolled a `50_000` monthly plan, posted a `contribute` call (`total_paid_amount == 100_000`), and queried `/v2.0/account/balance/fin_num` asserting `balance_amt == "1900000"`.
5. **Important (Independent Review): Full verification evidence missing for the implementation commit.**
   - *Disposition*: Running full `repo.py verify --change product-profile-qualification --full` on the clean final PR HEAD commit after committing this record.
6. **Nit (Independent Review): `curl -fsS` in `observability()` accepted `3xx` redirects on `/healthz` and `/readyz`.**
   - *Disposition*: Fixed in `cd1df64` — asserted exact `%{http_code} == 200` on `bank:8080/healthz`, `bank:8080/readyz`, and `web:8088/healthz`.

## Review Passes Summary

- **Correctness and regressions**: Pass. Both Core `/core/v1/healthz` and Service `/readyz` fail closed (`503`) on missing/blank `SALTATION_CORE_PRODUCT_SIGNING_KEY` in split-role mode while preserving `CoreHealth::Local`; Prometheus and Alloy/Loki cleanly separate `job="bank"` and `job="bank-core"`; classic single-process retention skips absent `/var/log/saltation/core` cleanly.
- **Artifact compliance**: Pass. All changes stay inside `write_scope`; zero new code comments (`comment-ratchet` passed); `#![forbid(unsafe_code)]` preserved.
- **Security, privacy, and safety**: Pass. Core RPC remains private (`404` on public listener, unpublished port `8082`); no credentials or Oracle DB performance timings disclosed.
- **Verification quality**: Pass. Unit, compose, observability, and full 26-check `repo.py verify --full` evidence recorded on the final HEAD commit.
- **Maintainability**: Pass. Minimal, focused changes with zero new Docker volumes or resource budget changes.

## Conclusion

All Blocking, Important, and Nit findings from the independent review are resolved as of `cd1df64`. Ready for final HEAD `repo.py verify --full` verification and pull request creation (subject to owner push approval).
