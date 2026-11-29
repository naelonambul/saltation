# Implementation Plan

## Summary

Implement Stage 10 v2 of the approved baseline (`spec.md` Stage 10, F-35–F-37, N-7, N-9, N-10) following the industry-standard event-streaming boundary (`bank` emits canonical `saltation.log/1` JSON only with **zero** Bronze or lakehouse logic — `bank/` is completely outside `write_scope`; shared `infra/iggy-connect/` owns the raw-to-Bronze projection across both OCI ARM64 and native x86-64 deployments):

1. **Shared `infra/iggy-connect/` Runtime, Patch & Config (OCI + x86-64 Native Single Source of Truth):**
   - `infra/iggy-connect/patches/iceberg-sink-raw-bronze.patch`: Rust patch (to be reviewed in Unit 4) against `apache/iggy` tag `server-0.9.0` (`core/connectors/sinks/iceberg_sink/src/sink.rs`):
     - At `IcebergSink::consume`, accept `Payload::Raw(Vec<u8>)` (from `schema = "raw"`), preserve exact verbatim incoming UTF-8 bytes as `raw_json` BEFORE `simd_json` parses a mutable buffer, validate `schema == "saltation.log/1"`, string types for required scalar fields (`event_id`, `event_type`, `occurred_at`, `recorded_at`, `channel`), string-or-null for optional IDs (`request_id`, `session_id`), and non-null `payload` (explicit `{}` valid; missing or `null` rejected — **never** fabricate `{}`), serialize `payload` to JSON string, replace each message with `Payload::Json(simd_json::OwnedValue)`, set `messages_metadata.schema = Schema::Json`, and invoke the stock static router & Iceberg Parquet writer once.
     - Validate and project the entire batch before routing so a mixed valid/invalid batch fails cleanly with zero rows or snapshot appended.
     - In `IcebergSink::open`, replace the 3-character S3 access-key/secret-key prefix log with a credential-free message while preserving rejection of partially configured credentials.
   - `infra/iggy-connect/Dockerfile`: multi-stage (`amd64`/`arm64`) build pinning `apache/iggy` `server-0.9.0` + Rust `1.98.0`, applying `patches/iceberg-sink-raw-bronze.patch` (`git apply --check` + `git apply`), building `cargo build --release --locked --bin iggy-connectors` and `cargo build --release --locked -p iggy_connector_iceberg_sink --lib`, and installing into a slim Debian runtime image with `libhwloc15` and `libudev1`.
   - `infra/iggy-connect/config.toml` & `infra/iggy-connect/sinks/iceberg.toml`: HTTP API disabled, `schema = "raw"`, stable consumer group `saltation-bronze`, absolute plugin path `/usr/local/lib/iggy/libiggy_connector_iceberg_sink.so`, `tables = ["bronze.raw_bank_events"]`, `store_path_style_access = true`.
2. **Idempotent Lakehouse Bootstrap CLI (`scripts/ops/bootstrap_lakehouse.py`, `scripts/ops/test_bootstrap_lakehouse.py`, `checks.json`):**
   - Pure Python 3 stdlib CLI (zero third-party deps, zero `#` comments), AWS SigV4 signing (`PUT`/`HEAD`), redirects disabled, `--s3-endpoint` / `--warehouse-s3-endpoint` split:
     - Creates/verifies RustFS bucket (`saltation-lake`), Lakekeeper bootstrap, `saltation` warehouse (`path-style-access: true`, `sts-enabled: false`, `flavor: s3-compat`), catalog prefix discovery (`GET /catalog/v1/config?warehouse=saltation`), `bronze` namespace, and `bronze.raw_bank_events` table (`schema`, `event_id`, `event_type`, `occurred_at`, `recorded_at`, `channel`, `payload`, `raw_json` required `string`; `request_id`, `session_id` optional `string`).
     - Rejects foreign buckets, mismatched warehouse settings, drifted/missing required columns, and unexpected `required=True` columns.
   - Register `ops-lakehouse-bootstrap` in `checks.json` (`group: "python"`).
3. **OCI ARM64 Lakehouse Overlay, N-7 Budget Enforcement, and Runbook (`infra/compose/platform.yml`, `infra/compose/.env.example`, `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`, `docs/dev-host.md`):**
   - `infra/compose/platform.yml`:
     - Isolated `lakehouse` and `catalog_db` (`internal: true`) networks; `iggy-connect` joins only `data` and `lakehouse` (build context `../iggy-connect`, default seccomp, `cap_drop: [ALL]`, `no-new-privileges: true`, no published ports).
     - `rustfs` (`rustfs/rustfs:1.0.7`, `10001:10001`, `tmpfs: [/tmp]`, `RUSTFS_CONSOLE_ENABLE: "false"`, `RUSTFS_TABLE_CATALOG_CREDENTIAL_VENDING: "disabled"`, `RUSTFS_ENABLE_SCANNER: "false"`, loopback `:9000` only), `catalog-pg` (`postgres:18-alpine`, `/var/lib/postgresql`, no published ports), `lakekeeper-migrate` (`restart: "no"`), `lakekeeper` (`quay.io/lakekeeper/catalog:v0.15.1`, `LAKEKEEPER__METRICS__PORT: "9102"`, **discrete `LAKEKEEPER__PG_HOST_R/W`, `PORT`, `USER`, `PASSWORD`, `DATABASE`, `SSL_MODE=disable`** — zero `postgresql://user:pass@` URIs).
     - N-7 CPU & memory limits: `SERVER 2.45` + `PLATFORM 0.90` + `CONNECTOR 0.15` = `3.50 vCPU` steady; `+ DRIVER 0.40` = `3.90 vCPU`; worst-case `+ lakekeeper-migrate 0.10` = **`4.00 vCPU`** (`16,106,127,360` bytes ≤ `PLATFORM_MEMORY_CAP = 16_500_000_000`).
   - `scripts/ops/check_compose_budget.py` & `test_compose_budget.py`: enforce static & runtime N-7 matrices across all 5 steady platform services + `lakekeeper-migrate` (`service_completed_successfully` dependency check + migration overlap `<= 4.00 vCPU`) + explicit `--platform` preflight selection.
   - `docs/dev-host.md`: rollout order applying reduced core quotas BEFORE starting lakehouse services, bootstrap CLI usage, N-9 `saltation_` volume accounting (70 GB cap / 56 GB alert), canonical `event_id` reconciliation against MongoDB `bank_logs.events`, and clean rollback keeping Stage 9 Iggy Dual-Sink intact.
4. **x86-64 Native `win-vmware-lab` Playbooks (`infra/lab/ansible/iggy.yml`, `infra/lab/ansible/lakehouse.yml`, `infra/lab/README.md`):**
   - Update `infra/lab/ansible/iggy.yml` to copy and apply the exact same `infra/iggy-connect/patches/iceberg-sink-raw-bronze.patch` before building `iggy-connectors` and `libiggy_connector_iceberg_sink.so` (rebuilding cleanly when patch digest changes).
   - Add `infra/lab/ansible/lakehouse.yml` (`hosts: lake` for PG16 loopback + RustFS 1.0.7 + Lakekeeper v0.15.1 discrete PG env vars + `bootstrap_lakehouse.py`; `hosts: iggy` copying the shared `infra/iggy-connect/config.toml` and `infra/iggy-connect/sinks/iceberg.toml` verbatim with runtime env overrides for addresses/credentials and starting `iggy-connectors.service`) and update `infra/lab/README.md` with the `lake` inventory group and secret keys.

## Files and components that change

- `infra/iggy-connect/{Dockerfile,config.toml,sinks/iceberg.toml,patches/iceberg-sink-raw-bronze.patch}`
- `infra/compose/{platform.yml,.env.example}`
- `scripts/ops/{bootstrap_lakehouse.py,test_bootstrap_lakehouse.py,check_compose_budget.py,test_compose_budget.py}`
- `checks.json`
- `infra/lab/{ansible/iggy.yml,ansible/lakehouse.yml,README.md}`
- `docs/dev-host.md`
- **Explicitly untouched:** `bank/**` (zero production or test edits in `bank/`).

## Order of work (delegated to `gpt-6.2-sol` medium workers, verified by coordinator, reviewed by `gpt-6.2-astra` medium)

1. **Unit 1 — Shared `infra/iggy-connect/` Patch, Dockerfile & Config**
   - Files: `infra/iggy-connect/patches/iceberg-sink-raw-bronze.patch`, `infra/iggy-connect/Dockerfile`, `infra/iggy-connect/config.toml`, `infra/iggy-connect/sinks/iceberg.toml`.
   - Proof: Patch applies cleanly (`git apply --check`) to `apache/iggy` `server-0.9.0`; TOML parses cleanly; `schema = "raw"` and HTTP API disabled verified.
2. **Unit 2 — Idempotent Bootstrap CLI, N-7 Budget Checker, OCI `platform.yml`, `.env.example`, `checks.json`, and `docs/dev-host.md`**
   - Files: `scripts/ops/bootstrap_lakehouse.py`, `scripts/ops/test_bootstrap_lakehouse.py`, `scripts/ops/check_compose_budget.py`, `scripts/ops/test_compose_budget.py`, `checks.json`, `infra/compose/platform.yml`, `infra/compose/.env.example`, `docs/dev-host.md`.
   - Proof: `python3 -m unittest scripts/ops/test_bootstrap_lakehouse.py scripts/ops/test_compose_budget.py -v`, zero `#` comments in `.py` files, zero `postgresql://` URIs, Compose config + `check_compose_budget.py static` pass.
3. **Unit 3 — x86-64 Native `infra/lab/ansible/{iggy.yml,lakehouse.yml}` and `infra/lab/README.md`**
   - Files: `infra/lab/ansible/iggy.yml`, `infra/lab/ansible/lakehouse.yml`, `infra/lab/README.md`.
   - Proof: YAML parse check, `iggy.yml` applies the shared `infra/iggy-connect/patches/iceberg-sink-raw-bronze.patch`, `lakehouse.yml` uses `schema = "raw"` and discrete Lakekeeper PG env vars.
4. **Unit 4 — Live OCI ARM64 v2 Bronze Smoke (Canonical `saltation.log/1` + Parquet Readback + Multi-Batch + Restart), `gpt-6.2-astra` Review, and Full PR-Head CI**
   - Proof: On OCI ARM64 (isolated project `s10v2smoke`, torn down cleanly after), build `saltation/iggy-connect:local` with the patch, verify logs do NOT leak any S3 key prefix, publish **canonical `saltation.log/1` JSON** (object `payload`, non-ASCII text, whitespace, extra `device_id`) in 2 successive batches, verify Lakekeeper snapshots + **read back actual Parquet rows from RustFS** proving byte-exact `raw_json` and stringified `payload`, verify container recreation persistence on the same volumes, obtain `gpt-6.2-astra` (`medium`) independent review, commit `changes/stage10-lakehouse-bronze-v2/review.md`, and pass full Python 3.13 + OCI PR-head CI.

## Expected byproducts and cleanup

- `.evidence/<run-id>/`: ignored verification evidence.
- Temporary OCI smoke project `s10v2smoke`: torn down (`down -v --remove-orphans`) immediately after capture, leaving only `cloudflared-oci-vpc`.

## Tests and proof

- Unit tests: `scripts/ops/test_bootstrap_lakehouse.py` (SigV4, split endpoints, idempotency, drift + extra required column rejection, redirects) and `scripts/ops/test_compose_budget.py` (5 steady platform services + `lakekeeper-migrate` dependency & overlap `<= 4.00 vCPU` + explicit `--platform` preflight).
- Live OCI ARM64 v2 smoke: canonical `saltation.log/1` → Iggy → patched `iggy-connect` (`schema = "raw"`) → Lakekeeper + RustFS → **actual Parquet readback** asserting byte-exact `raw_json`, stringified `payload`, zero secret prefix in logs, multi-batch append, and restart persistence.
- Repository gates: `repo.py status`, `comment-ratchet`, `GitGuardian`, and full PR-head GitHub Actions CI (Python 3.13 + OCI `oracle-integration`).

## Risks and mitigations

- **Patch drift across OCI and x86-64:** Mitigated by storing a single shared patch at `infra/iggy-connect/patches/iceberg-sink-raw-bronze.patch` consumed by both `infra/iggy-connect/Dockerfile` and `infra/lab/ansible/iggy.yml`.
- **Upstream `AutoCommitWhen::PollingMessages`:** Mitigated by retaining Phase 1 Dual-Sink (MongoDB `bank_logs` + Iggy), batch-level pre-validation in the patched sink, and documented `event_id` reconciliation.
- **GitGuardian false positives & comment ratchet:** Mitigated by Lakekeeper discrete PG env vars (zero `postgresql://user:pass@` URIs) and zero `#` comments in `.py` files.

## Rollback or recovery

- To roll back Stage 10 operationally while keeping Stage 9 `iggy` Dual-Sink active, stop only the Stage 10 services (`iggy-connect`, `lakekeeper`, `catalog-pg`, `rustfs`) with `-f infra/compose/platform.yml` still loaded (preserving volumes); full code rollback is a standard `git revert`.

## Open questions

- None blocking Stage 10 v2. (Stage 11 `pipelines/` + `ml/` follows immediately on top of this clean Bronze contract.)
