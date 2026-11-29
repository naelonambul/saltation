# Plan: `stage11-medallion-pipelines-ml`

## Goal

Stand up and verify the separated **Python 3.14** environments, CI gates, OCI ARM64 on-demand Compose services, N-7 budget enforcement, and native x86-64 Ansible provisioning for top-level **`pipelines/`** (Sail `v0.7.3` Medallion ETL) and **`ml/`** (offline ML training, ONNX export, and RustFS archival), using **minimal end-to-end verification jobs**.

Detailed business modeling (full Bronze/Silver/Gold Kimball Star Schema, rolling velocity features, subject-grain `truth` joins, and production FDS model training/tuning) is intentionally deferred to dedicated follow-on modeling work with the owner on top of this verified foundation.

## Scope & Architecture

### 1. `pipelines/` (Python 3.14 On-Demand Sail Runtime & Smoke Pipeline)

- `pipelines/pyproject.toml`, committed `pipelines/uv.lock` (`requires-python = ">=3.14,<3.15"`, `pysail==0.7.3`, `pyspark-client>=4.2,<5`, `ruff`, `pytest`, `import-linter`), `pipelines/Dockerfile` (`ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`, `TZ=UTC`, non-root user `10001:10001`).
- `pipelines/saltation_pipelines/`:
  - `config.py`: Env/CLI configuration (Lakekeeper URL, warehouse `saltation`, RustFS S3 endpoint & static credentials, optional `--sail-url` or in-process `SparkConnectServer`); fail closed on missing required credentials.
  - `session.py`: Sail `v0.7.3` Spark Connect session builder pinning `TZ=UTC`, `spark.sql.session.timeZone=UTC`, Iceberg REST catalog (`sts-enabled: false`, `path-style-access: true`), and idempotent Lakekeeper namespace creation (`silver`, `gold_dw`, `ai_ready`).
  - `smoke.py` & `cli.py`: Minimal end-to-end Medallion verification job (`python -m saltation_pipelines`) reading `bronze.raw_bank_events`, creating/appending `silver.smoke_events` (deduplicated by `event_id` with UTC `event_time` and KST `business_date`), `gold_dw.smoke_daily` (daily count/channel summary), and `ai_ready.smoke_features` (numeric feature columns + binary label), emitting a JSON summary containing the committed `ai_ready.smoke_features` Iceberg `snapshot_id`.
- `pipelines/tests/`: Pure unit tests (no Docker required) verifying config fail-closed validation, KST date normalization under `TZ=UTC`, and smoke transform logic.
- `scripts/dev/ci-pipelines.sh`: Docker `uv:0.9.0-python3.14-bookworm-slim` wrapper running `uv sync --frozen`, `ruff check`, `ruff format --check`, `lint-imports` (no `bank` or `ml` imports), and `pytest -q`.

### 2. `ml/` (Python 3.14 On-Demand ML/ONNX Runtime & Smoke Pipeline)

- `ml/pyproject.toml`, committed `ml/uv.lock` (`requires-python = ">=3.14,<3.15"`, `pyiceberg`, `pyarrow`, `scikit-learn`, `skl2onnx`, `onnxruntime`, `ruff`, `pytest`, `import-linter`), `ml/Dockerfile` (`ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`, `TZ=UTC`, non-root user `10001:10001`, zero Sail/Spark/Oracle/Mongo dependencies).
- `ml/saltation_ml/`:
  - `config.py`: Env/CLI configuration (Lakekeeper URL, warehouse `saltation`, RustFS S3 endpoint & static credentials, `--model-version`, optional `--snapshot-id`, `--seed`); fail closed on missing required credentials.
  - `smoke.py` & `archive.py` & `cli.py`: Minimal end-to-end ML verification job (`python -m saltation_ml`) that loads `ai_ready.smoke_features` via `pyiceberg` + `pyarrow` at `--snapshot-id` (or current snapshot, recording exact `snapshot_id`), trains a deterministic `scikit-learn` classifier, exports `model.onnx` (`skl2onnx`, `zipmap=False`), asserts `onnxruntime.InferenceSession` numerical parity (`max_abs_diff < 1e-4`), and uploads via stdlib SigV4 (redirects disabled) to RustFS `saltation-lake`:
    - `models/<model_version>/model.onnx`, `models/<model_version>/metadata.json` (with `ai_ready_snapshot_id`, `sha256`, `feature_names`, metrics), and `models/latest.json`.
    - `archives/ai_ready/<snapshot_id>/smoke_features.parquet` and `archives/ai_ready/<snapshot_id>/manifest.json`.
- `ml/tests/`: Pure unit tests verifying fail-closed config, deterministic training, ONNX export + `onnxruntime` numerical parity, and SigV4 archival (mock HTTP server + redirect rejection).
- `scripts/dev/ci-ml.sh`: Docker `uv:0.9.0-python3.14-bookworm-slim` wrapper running `uv sync --frozen`, `ruff check`, `ruff format --check`, `lint-imports` (no `bank`, `pipelines`, `pysail`, `pymongo`, `oracledb` imports), and `pytest -q`.

### 3. OCI ARM64 Compose, N-7 Budget, CI & Native x86-64 Ansible

- `infra/compose/platform.yml` & `infra/compose/.env.example`:
  - Add on-demand `pipelines` (`profiles: [pipelines]`, `build: { context: ../../pipelines }`, `image: saltation/pipelines:local`, `0.40 vCPU / 1g`, `TZ: UTC`, `cap_drop: [ALL]`, `no-new-privileges: true`, no published ports, `:-` interpolation with fail-closed entrypoint guard) and `ml` (`profiles: [ml]`, `build: { context: ../../ml }`, `image: saltation/ml:local`, `0.40 vCPU / 1g`, `TZ: UTC`, `cap_drop: [ALL]`, `no-new-privileges: true`, no published ports, `:-` interpolation with fail-closed entrypoint guard).
  - Preserve Stage 9 broker-only `up -d iggy` with only `IGGY_PASSWORD`.
- `scripts/ops/check_compose_budget.py` & `scripts/ops/test_compose_budget.py`:
  - Register `pipelines` and `ml` as platform-only mutually exclusive on-demand jobs alongside `generator`/`loadtest`.
  - Enforce `platform-pipelines` / `platform-ml` (`3.90 vCPU / 16,106,127,360 bytes`) and `platform-migrate-pipelines` / `platform-migrate-ml` (`4.00 vCPU / 16,374,562,816 bytes <= 16.5 GB`).
- `checks.json`: Register `pipelines-lint`, `pipelines-test`, `ml-lint`, `ml-test` under `group: "python"` (zero `#` comments in all `.py` files).
- `infra/lab/ansible/sail.yml` & `infra/lab/README.md`:
  - Deploy on `hosts: sail` (Ubuntu 24.04 x86-64) using `uv` to create separate **Python 3.14** virtualenvs `/opt/saltation/venvs/pipelines` and `/opt/saltation/venvs/ml`, protected `0600` env files targeting `groups['lake'][0]`, and cgroup-bounded on-demand runners (`systemd-run --scope -p MemoryMax=...`, `TZ=UTC`).
  - Document adding `sail`'s `/32` LAN IP to `lakehouse_allowed_cidrs` on the `lake` VM.
- `docs/dev-host.md`: Document OCI on-demand `pipelines` and `ml` execution and N-7 mutual exclusion.

## Implementation Units

- **Unit 1 (`pipelines/`):** `pipelines/**`, `scripts/dev/ci-pipelines.sh`.
- **Unit 2 (`ml/`):** `ml/**`, `scripts/dev/ci-ml.sh`.
- **Unit 3 (Infra, Budget, Checks & Docs):** `infra/compose/{platform.yml,.env.example}`, `scripts/ops/{check_compose_budget.py,test_compose_budget.py}`, `checks.json`, `infra/lab/{ansible/sail.yml,README.md}`, `docs/dev-host.md`.
- **Unit 4 (OCI ARM64 Live E2E Smoke & Independent Review):**
  - Build `saltation/pipelines:local` and `saltation/ml:local` (Python 3.14, ARM64) on OCI.
  - Run isolated `s11smoke` E2E on OCI ARM64 (with `trap` cleanup): Stage 10 Bronze stack → seed canonical events → run on-demand `pipelines` (`bronze → silver → gold_dw → ai_ready`) → pass emitted `snapshot_id` to on-demand `ml` → verify Iceberg tables/snapshots, `model.onnx` + `onnxruntime` parity, and RustFS `models/` + `archives/ai_ready/<snapshot_id>/` objects → full cleanup (`cloudflared-oci-vpc` only).
  - Independent `gpt-6.2-astra` (`medium`) review on `main..HEAD` + `changes/stage11-medallion-pipelines-ml/review.md`.

## Acceptance Criteria

1. `bank/**` has zero modifications.
2. `repo.py status --change stage11-medallion-pipelines-ml` is `ok`, and all routed checks (`pipelines-lint`, `pipelines-test`, `ml-lint`, `ml-test`, `ops-compose-budget-tests`, `compose-config`, `compose-budget`, `comment-ratchet`) pass on Python 3.14 with zero `#` comments in `.py` files and zero `postgresql://` URIs.
3. Live OCI ARM64 E2E smoke proves `bronze.raw_bank_events` → `pipelines` (Sail `v0.7.3`) → `ai_ready` Iceberg snapshot → `ml` (`pyiceberg` + `skl2onnx` + `onnxruntime`) → RustFS model & snapshot archival end-to-end.
4. Independent `gpt-6.2-astra` (`medium`) review returns `APPROVE`.
