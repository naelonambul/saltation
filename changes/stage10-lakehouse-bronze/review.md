# Review Record — `stage10-lakehouse-bronze`

- **Reviewed implementation commit:** `d06d6b3` (squashed Stage 10 implementation including Lakekeeper discrete PG env vars)
- **Approved plan digest:** `sha256:2f3c3c6ac567934ba691fa9c64de18bf21e6fc5b42341d873311842f0491c815` (`by naelonambul`)
- **Delegation route (`change-execution`):** Coordinator planned and verified; **`gpt-6.2-sol` (`medium`)** validated the plan, implemented Units 1, 2, 3, 3b, and review fixes, and performed the independent review.

## Verification Summary

1. **Local verification (`f9ae04f`, Python 3.13):**
   - `python3 -m unittest scripts/ops/test_bootstrap_lakehouse.py scripts/ops/test_compose_budget.py scripts/ops/test_event_contracts.py -v`: **59 tests OK** (`15` bootstrap + `20` budget + `24` event contracts).
   - YAML parse (`infra/compose/platform.yml`, `infra/lab/ansible/lakehouse.yml`): `YAML OK`.
   - `python3 scripts/repo.py status --change stage10-lakehouse-bronze`: `status: ok`, `readiness=ready`.
2. **OCI ARM64 verification (`ssh oracle`):**
   - `scripts/dev/ci-rust.sh fmt`, `clippy` (`--locked --all-targets -- -D warnings`), `test`: all passed on `7c1e1be` (no Rust edits in `ca4bc58` or `f9ae04f`).
   - `docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env.example --profile local --profile platform config -q`: passed (`exit 0`).
   - `python3 scripts/ops/check_compose_budget.py static`: passed (`platform-server 3.50`, `platform-generator/loadtest 3.90`, worst-case migration overlap `4.00 vCPU` / `16,106,127,360` bytes ≤ `16.5 GB`).
   - **Live OCI ARM64 Bronze smoke (`s10smoke`, torn down cleanly after capture):**
     - Built `saltation/iggy-connect:local` (`apache/iggy` `server-0.9.0`, `iggy-connectors` + `libiggy_connector_iceberg_sink.so`).
     - Ran `scripts/ops/bootstrap_lakehouse.py` twice idempotently (`--s3-endpoint http://127.0.0.1:29000 --warehouse-s3-endpoint http://rustfs:9000`).
     - Published 5 Bronze-encoded `saltation.log/1` events to Iggy, started `iggy-connect` under default seccomp with HTTP API disabled, and verified `Routed 5 messages to iceberg table raw_bank_events successfully` and Lakekeeper `bronze.raw_bank_events` snapshot (`snapshots=1`, `added-records=5`, `added-data-files=1`, `5,812 bytes`).
3. **Full PR-head CI (Python 3.13 + OCI `oracle-integration` + `mobile-browser-dates`):**
   - Runs automatically across all check groups on GitHub Actions upon PR creation and is reported separately on the PR before merge.

## Independent Review Findings & Disposition (`gpt-6.2-sol` medium)

1. **OCI rollout ordering could transiently exceed 4.00 vCPU (`docs/dev-host.md`):** Resolved in `f9ae04f` — operator runbook now applies and audits reduced core limits before starting `iggy` or lakehouse services.
2. **Retained Stage 9 legacy event cutover & replay (`docs/dev-host.md`, `infra/lab/README.md`):** Resolved in `f9ae04f` — both runbooks reflect `bank`'s Bronze encoder and document initial consumer-group checkpoints plus MongoDB replay preserving original `event_id` and full envelopes.
3. **RustFS 1.0.7 object-storage-only isolation (`infra/compose/platform.yml`, `infra/lab/ansible/lakehouse.yml`):** Resolved in `f9ae04f` — console and catalog credential vending disabled in both deployments; private `lakehouse` network / loopback isolation documented because RustFS 1.0.7 unconditionally registers catalog routes on the S3 listener.
4. **Existing Bronze table conflict check missed extra required columns (`scripts/ops/bootstrap_lakehouse.py`, `test_bootstrap_lakehouse.py`):** Resolved in `f9ae04f` — unexpected `required=True` columns are now rejected with a regression test.
5. **Pre-merge full Python 3.13 verification (`REVIEW.md`):** Executed on GitHub Actions PR-head CI (Python 3.13 across all groups including `oracle-integration` and `ops-lakehouse-bootstrap`) prior to owner merge.

## Conclusion

- **Important code/config findings remaining:** None.
- **OTN & privacy check:** No secrets, real LAN IPs, or Oracle Database performance metrics are included.
