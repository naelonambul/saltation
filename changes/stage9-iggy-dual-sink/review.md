# Review Record — `stage9-iggy-dual-sink`

- **Reviewed implementation commit:** `4216e38`
- **Approved plan digest:** `sha256:0a893e5fde1b572dabcbee14657b85f41eb20c91c698ddf5c9b3d4226f68fc4e` (`by naelonambul`)
- **Independent reviewer:** `gpt-6.2-astra` (`medium`) via `codex-companion.mjs`
- **Full verification evidence:** `.evidence/20261128T235838705095Z/evidence.json` (`complete: true`, 21/21 checks passed, 0 failed, 0 blocked, 0 not-run)

## Verification Summary (`python3 scripts/repo.py verify --change stage9-iggy-dual-sink --full` on OCI ARM64 for `4216e38`)

- `control-plane`: passed (`48.2s`)
- `comment-ratchet`: passed (`48.5s`)
- `ops-observability`, `ops-event-contracts`, `ops-security-negative`, `ops-compose-budget-tests`: all passed (`0.1s–0.8s`)
- `rust-fmt`: passed (`7.1s`)
- `rust-clippy`: passed (`15.8s`, `--locked --all-targets -- -D warnings`, `#![forbid(unsafe_code)]`)
- `rust-unit`: passed (`55.6s`, 86 passed, 0 failed)
- `web-lint`, `web-typecheck`, `web-test`, `web-build`: all passed (`5.1s–9.0s`)
- `py-lint`, `py-test`, `loadtest-lint`, `loadtest-test`: all passed (`1.8s–14.4s`)
- `compose-config`: passed (`0.1s`)
- `compose-budget`: passed (`0.3s`, core `server 3.35` / `generator 4.00` / `loadtest 4.00` vCPU and merged platform `platform-server 3.45` / `platform-generator 4.00` / `platform-loadtest 4.00` vCPU)
- `oracle-integration`: passed (`929.5s`, including `dual_sink_outage_and_recovery` verifying `503`, `202 Accepted`, and `303` redirect retention of `OUTBOX` rows followed by full drain with zero MongoDB duplicates)
- `mobile-browser-dates`: passed (`1542.6s`)

## Independent Review Findings & Disposition (`gpt-6.2-astra` medium)

1. **Silent fallback if Iggy client init failed (`outbox_relay/mod.rs`):** Resolved in `935122e` — `IggySink::new` runs fail-fast in `bank/src/main.rs` before spawning the relay worker.
2. **Permissive `2xx` publish status check (`iggy.rs`):** Resolved in `935122e` — explicit `200`/`201`/`204` allowlist on both initial and `401`-retry attempts, tested against `202 Accepted` in both unit and `outbox.rs` integration tests.
3. **N-7 platform CPU overage & runtime audit (`platform.yml`, `check_compose_budget.py`):** Resolved in `935122e` + `86e7803` + `4216e38` — rebudgeted `platform.yml` (`iggy 0.25`, `bank 1.15`, `generator`/`loadtest 0.55` → `4.00 vCPU` max), added `static_platform_matrix`, supported active `iggy` in `runtime_phase`, and added explicit `--platform` flag for `--plan-driver` so a core-only driver launch against an active platform (`4.10 vCPU`) is rejected.
4. **Native Ansible `cargo build` package mismatch (`infra/lab/ansible/iggy.yml`):** Resolved in `935122e` — separated binary build (`--bin iggy-server --bin iggy-connectors`) from library build (`-p iggy_connector_iceberg_sink --lib`) and checked all three installed artifacts before skipping.
5. **N-9 bounded retention & microsecond unit (`iggy.rs`):** Resolved in `935122e` + `86e7803` + `4216e38` — converted `IGGY_MESSAGE_EXPIRY_SECS` to microseconds (`604_800_000_000` default) with checked arithmetic, rejected `0` and `u64::MAX` (`NeverExpire`/`Unlimited` sentinels) in both config parsing and existing-topic `GET` verification on conflict.
6. **Stale `state.ensured` after broker restart (`iggy.rs`):** Resolved in `935122e` — `404`/missing-topology clears `state.ensured` so the next retry recreates stream/topic on the same `IggySink`.
7. **HTTP redirect bypass on publish (`iggy.rs`):** Resolved in `86e7803` — disabled redirects via `reqwest::redirect::Policy::none()` and added `303` regression tests in `iggy.rs` and `bank/tests/outbox.rs`.
8. **Revision-bound full verification evidence (`review.md`):** Resolved here — cites clean `4216e38` run `.evidence/20261128T235838705095Z/evidence.json`.

## Conclusion

- **Important findings remaining:** None (pending final confirmation pass by `gpt-6.2-astra` medium and complete PR-head CI run on GitHub Actions).
- **OTN & privacy check:** No secrets, real LAN IPs, or Oracle Database performance metrics are included.
