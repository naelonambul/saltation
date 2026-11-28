# Review Record — `stage9-iggy-dual-sink`

- **Reviewed implementation commit:** `9494b6c`
- **Approved plan digest:** `sha256:31e80b14f65b929b9e324f24275f94effa4a30bd7323680bbb05c4468722b3fb` (`by naelonambul`)

## Verification Performed

1. **OCI ARM64 Rust & Compose verification (`ssh oracle`):**
   - `scripts/dev/ci-rust.sh fmt`: passed (`exit 0`)
   - `scripts/dev/ci-rust.sh clippy`: passed (`--locked --all-targets -- -D warnings`, `exit 0`, `#![forbid(unsafe_code)]`)
   - `scripts/dev/ci-rust.sh test`: passed (`84 passed; 0 failed`, including `iggy.rs` unit tests for env validation, 500-event batch publish, `409` idempotency, `401` re-authentication, and `5xx`/connection error propagation)
   - `docker compose -f infra/compose/compose.yml --env-file infra/compose/.env.example --profile local --profile tools config -q`: passed (`exit 0`)
   - `docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env.example --profile local --profile platform config -q`: passed (`exit 0`)
   - `python3 scripts/ops/check_compose_budget.py static`: passed (`server: 3.35 vCPU`, `generator/loadtest: 4.00 vCPU`, within 4 vCPU / 14 GB core cap)
2. **Local control-plane & ops verification:**
   - `python3 scripts/repo.py status --change stage9-iggy-dual-sink`: `status: ok`, `readiness=ready`
   - `python3 scripts/tests/run.py`: `317 tests OK (skipped=4)`
   - `python3 -m unittest scripts/ops/test_event_contracts.py scripts/ops/test_compose_budget.py -v`: `38 tests OK`
   - YAML parse check (`iggy.yml`, `platform.yml`, `compose.yml`): `YAML OK`
3. **Full PR CI (`oracle-integration` including `bank/tests/outbox.rs::dual_sink_outage_and_recovery`):**
   - Runs automatically on the OCI self-hosted GitHub Actions runner upon PR creation/push.

## Review Passes (`REVIEW.md`)

1. **Correctness & regressions:** Verified dual-sink ordering (`Oracle OUTBOX` rows are deleted only after both MongoDB journaled insert and Apache Iggy HTTP batch publish succeed). Unsetting `IGGY_HTTP_URL` preserves exact MongoDB-only behavior.
2. **Artifact compliance:** Every changed file stays within `change.json` `write_scope` and satisfies `spec.md` F-36, N-7, N-10 and the approved `plan.md`.
3. **Security, privacy & safety:** No secrets, real LAN IPs, or Oracle Database performance metrics committed. `IGGY_PASSWORD` is required fail-fast when `IGGY_HTTP_URL` is set, never logged, and `infra/lab/ansible/iggy.yml` marks secret tasks `no_log: true`. `platform.yml` publishes loopback-only ports and drops all Linux capabilities (`cap_drop: [ALL]`, `no-new-privileges:true`).
4. **Verification quality:** Deterministic unit, clippy, fmt, Compose, budget, event-contract, and control-plane checks all passed without weakening any gate.
5. **Maintainability:** Zero comments added to new Rust/Compose/Ansible code; pure-Rust `reqwest` (`rustls-tls`) adds no C dependencies.

## Findings & Conclusion

- **Important findings:** None.
- **Conclusion:** Ready for PR push, OCI `oracle-integration` CI verification, and owner review/merge.
