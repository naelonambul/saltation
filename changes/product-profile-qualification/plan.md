# Plan — `product-profile-qualification`

## Goal

Complete Phase 8 of the post-Core-split refactoring roadmap by enforcing fail-closed readiness when `SALTATION_CORE_PRODUCT_SIGNING_KEY` is missing in split-role deployments, separating Service and Core telemetry (`job="bank"` vs `job="bank-core"`), and qualifying live split-role profiles for signed product movements, Mobile/Web public health, and private Core RPC boundaries.

## Scope

Allowed write scope:
- `bank/crates/core/src/core_rpc/mod.rs`
- `bank/crates/service/src/app.rs`
- `bank/tests/listeners.rs`
- `bank/Dockerfile`
- `infra/compose/compose.yml`
- `infra/observability/alloy/config.alloy`
- `infra/observability/prometheus/prometheus.yml`
- `infra/observability/grafana/dashboards/bank.json`
- `scripts/dev/it-oracle.sh`
- `scripts/ops/retention.py`
- `scripts/ops/test_retention.py`
- `changes/product-profile-qualification/**`

## Implementation Steps

1. **Fail-closed readiness for `SALTATION_CORE_PRODUCT_SIGNING_KEY` (split-role)**:
   - In `bank/crates/core/src/core_rpc/mod.rs`, update `healthz` to check the injected `SALTATION_CORE_PRODUCT_SIGNING_KEY` extension and return `503 SERVICE_UNAVAILABLE` (`{"ok":false,"product_signing_key":"missing"}`) when missing or blank; keep `200 OK` (`{"ok":true}`) when present.
   - In `bank/crates/service/src/app.rs`, update `readyz` so that under `CoreHealth::Remote` (`Role::Service`), if `SALTATION_CORE_PRODUCT_SIGNING_KEY` is missing or blank, return `503 SERVICE_UNAVAILABLE` (`{"status":"not_ready","oracle":"ok","core":"ok","product_signing_key":"missing"}`). Keep `CoreHealth::Local` (`Role::All`) behavior unchanged.
   - In `infra/compose/compose.yml`, require `SALTATION_CORE_PRODUCT_SIGNING_KEY: ${SALTATION_CORE_PRODUCT_SIGNING_KEY:?}` on both `bank-core` and `bank`.
   - In `scripts/dev/it-oracle.sh`, generate/backfill `SALTATION_CORE_PRODUCT_SIGNING_KEY` in `.env.it` alongside `SALTATION_CORE_RPC_TOKEN`.

2. **Separate Service vs Core telemetry (`job="bank"` vs `job="bank-core"`)**:
   - In `bank/Dockerfile`, create `/var/log/saltation/core` owned by `10001:10001`.
   - In `infra/compose/compose.yml`, set `bank-core`'s `SALTATION_LOG_DIR: /var/log/saltation/core` (keeping `bank`'s `SALTATION_LOG_DIR: /var/log/saltation` on the shared `applogs` volume so existing `e2e` and classic-profile log paths remain intact).
   - In `infra/observability/alloy/config.alloy`, keep `local.file_match "bank"` on `/var/log/saltation/app*.log` (`job = "bank"`) and add `local.file_match "bank_core"` + `loki.source.file "bank_core"` on `/var/log/saltation/core/app*.log` (`job = "bank-core"`).
   - In `infra/observability/prometheus/prometheus.yml`, split `scrape_configs` into `job_name: bank` (`targets: ["bank:9100"]`) and `job_name: bank-core` (`targets: ["bank-core:9100"]`).
   - In `infra/observability/grafana/dashboards/bank.json`, update the Loki `app.log` panel expression to `{job=~"bank|bank-core"}` so both processes appear while remaining filterable by `job`.
   - In `scripts/ops/retention.py` and `scripts/ops/test_retention.py`, apply `app*.log` retention to both `/var/log/saltation` and `/var/log/saltation/core` (ignoring missing `/var/log/saltation/core` in single-process profiles).
   - In `scripts/dev/it-oracle.sh`, also clean `/var/log/saltation/core/app*.log` during log reset.

3. **Profile qualification & signed product movement smoke**:
   - In `bank/tests/listeners.rs`:
     - Update the split-role process test to configure `SALTATION_CORE_PRODUCT_SIGNING_KEY` on both `core` and `service`, exercise an end-to-end signed product movement through the public Service listener (`POST /savings/v1/plans` -> Core RPC `/core/v1/movements` -> ledger debit), and verify `/core/v1/healthz` is `404` on the public listener while `/healthz` and `/readyz` are `200 OK`.
     - Add explicit negative readiness tests proving `/core/v1/healthz` returns `503` when `core` lacks `SALTATION_CORE_PRODUCT_SIGNING_KEY` and `/readyz` returns `503` when `service` lacks `SALTATION_CORE_PRODUCT_SIGNING_KEY`.
   - In `scripts/dev/it-oracle.sh` (`observability()`):
     - Verify Mobile/Web public paths healthy (`http://bank:8080/healthz`, `http://bank:8080/readyz`, `http://web:8088/healthz` -> `200`) and Core RPC private (`http://bank:8080/core/v1/healthz` -> `404`).
     - Verify Prometheus scrapes separate `up{job="bank",instance="bank:9100"} == 1` and `up{job="bank-core",instance="bank-core:9100"} == 1`.
     - Verify Loki ingests separate `{job="bank"}` and `{job="bank-core"}` log streams.

## Constraints

- Preserve `#![forbid(unsafe_code)]`, zero new code comments (`comment-ratchet`), integer-only KRW amounts, and fixed institution code `998`.
- Do not modify `compose.yml` service resource budgets or add new Docker volumes.
- Do not disclose Oracle Database performance timings or wait stats in committed files, `review.md`, or PR text.

## Verification

- `python3 scripts/repo.py status --change product-profile-qualification`
- `python3 scripts/oracle_pr_route.py --local-change product-profile-qualification`
- `python3 scripts/repo.py verify --change product-profile-qualification --full` (26/26 checks including `ops-observability`, `compose-config`, `compose-classic-config`, `compose-budget`, `rust-fmt`, `rust-clippy`, `rust-unit`, and `oracle-integration` covering `listeners` and `observability`)
- Independent read-only review (`gpt-6.2-astra --effort low`) recorded in `changes/product-profile-qualification/review.md`.
