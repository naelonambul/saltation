# Review: `stage10-lakehouse-bronze-v2`

- **Reviewed Revision:** `a7bcfd3` (`main..HEAD`, base `749b174`)
- **Independent Reviewer:** `gpt-6.2-astra` (`medium`)
- **Verdict:** **APPROVE** (0 Important, 0 Nit after 3-pass review: `0053518` -> `298fb51` -> `a7bcfd3`)

## Summary of Findings & Resolutions

1. **[Important #1 — Resolved in `298fb51`]** Aligned native Ansible inventory group to `lake` (`hosts: lake`, `groups['lake']`) in `infra/lab/ansible/lakehouse.yml` and `infra/lab/README.md`, matching `changes/stage10-lakehouse-bronze-v2/plan.md`.
2. **[Important #2 — Resolved in `298fb51` + `a7bcfd3`]** Added a persistent `nftables` allowlist (IPv4 + IPv6) on the `lake` VM before starting RustFS and Lakekeeper, permitting TCP `22` (SSH) independently and restricting TCP `9000`, `8181`, and `9102` to loopback, `iggy` `ansible_host` IPs, and explicit `lakehouse_allowed_cidrs` (without implicitly adding the Ansible SSH peer). Live rule verification runs prior to service startup.
3. **[Important #3 — Resolved in `298fb51`]** Preserved Stage 9 broker-only `up -d iggy` with only `IGGY_PASSWORD` in `infra/compose/platform.yml` (`:-` for Stage 10 secrets) while keeping all 5 Lakehouse services fail-closed when Stage 10 credentials are empty. Verified live on OCI ARM64 (`iggy` healthy in 2s; `rustfs rc=1`, `catalog-pg rc=2`, `lakekeeper-migrate rc=2`, `lakekeeper rc=2`, `iggy-connect rc=2`).
4. **[Nit — Resolved in `298fb51`]** Updated the canonical replay example in `docs/dev-host.md` to pass the bearer token via `curl -K -` stdin config rather than process arguments.

## Verification Evidence

- **Boundary Purity:** `git diff main..HEAD -- bank/` is empty (`bank/**` 100% untouched; pure `saltation.log/1` broker contract).
- **Local `repo.py status --change stage10-lakehouse-bronze-v2`:** `readiness=ready`, `status: ok`.
- **Local `repo.py verify` on `a7bcfd3`:**
  - `core`: `.evidence/20261129T053811106040Z/evidence.json` (`control-plane`, `comment-ratchet` passed).
  - `python`: `.evidence/20261129T054022364876Z/evidence.json` (`ops-observability`, `ops-event-contracts`, `ops-security-negative`, `ops-compose-budget-tests`, `ops-lakehouse-bootstrap` passed; 62 unit tests, zero `#` comments, zero `postgresql://` URIs).
- **OCI ARM64 Live Verification (`0053518` & `298fb51`):**
  - `docker compose config --quiet` (core + platform) and `check_compose_budget.py static` passed (`3.50` steady / `3.90` driver / `4.00` migration overlap vCPU, `16,106,127,360` bytes).
  - `docker build -t saltation/iggy-connect:local infra/iggy-connect` passed on ARM64 (`git apply --check`, `git apply`, `cargo test --locked -p iggy_connector_iceberg_sink --lib` 5/5 tests, release build).
  - Live `s10v2smoke` E2E passed: idempotent `bootstrap_lakehouse.py` x2, 2 canonical `saltation.log/1` batches -> 2 Iceberg snapshots (`added-records=1` each), zero S3 credential prefixes in `iggy-connect` logs, HTTP API disabled, Parquet direct readback from RustFS confirming byte-exact `raw_json` fidelity and stringified `payload`, and container recreation snapshot persistence.
  - Stage 9 broker-only `up -d iggy` (without Stage 10 secrets) + fail-closed checks on all 5 Lakehouse services passed on `298fb51`.
  - OCI host cleaned cleanly (`cloudflared-oci-vpc` only).
- **Remaining CI Gates:** Full GitHub Actions PR-head CI (including `oracle` / `rust` / `web` / `python` / `core` groups and GitGuardian) will run upon PR creation.
