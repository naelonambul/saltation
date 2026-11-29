# Review: `stage11-medallion-pipelines-ml`

- **Reviewed Revision:** `2d563ba` (`main..HEAD`, base `7e772f2`)
- **Independent Reviewer:** `gpt-6.2-astra` (`medium`)
- **Verdict:** **APPROVE** (0 Important, 0 Nit after 4-pass review: `bbbbd1f` -> `6034800` -> `691cfdf` -> `2d563ba`)

## Summary of Findings & Resolutions

1. **[Important #1 — Resolved in `6034800`, `691cfdf`, `2d563ba`]** Hardened `ml/` model version publication in `ml/saltation_ml/{archive,smoke}.py`:
   - Signed conditional `If-None-Match: *` PUTs for `models/<version>/model.onnx` and `models/<version>/metadata.json` prevent concurrent conflicting publishers from interleaving bytes and metadata.
   - Retry verification performs type-sensitive canonical JSON equality (`json.dumps(..., sort_keys=True, allow_nan=False)`) on `metadata.json` and verifies the stored `model.onnx` SHA-256 before issuing any PUT.
   - Regression tests in `ml/tests/test_smoke.py` cover conflicting metadata, type-only mismatches (`{"accuracy": True}`), missing/tampered `model.onnx` (all zero PUTs), identical retries, and two-thread concurrent conflicting publishers.
2. **[Important #2 — Resolved in `6034800`]** Added snapshot lineage verification (`get_table_snapshot_state` comparing `parent_snapshot_id == before_snapshot_id`) in `pipelines/saltation_pipelines/{session,smoke}.py` with an intervening-commit regression test in `pipelines/tests/test_smoke.py`, and documented single serialized `saltation-pipelines` writer discipline in `infra/lab/README.md`.
3. **[Nit — Resolved in `6034800`]** Aligned both runbooks (`docs/dev-host.md`, `infra/lab/README.md`) to use `ai_ready_snapshot_id`.

## Verification Evidence

- **Boundary Purity:** `git diff main..HEAD -- bank/` is empty (`bank/**` 100% untouched); `lint-imports` enforces `pipelines/` <-> `ml/` <-> `bank/` isolation.
- **Local `Python 3.14.10` (`2d563ba`):**
  - `repo.py status --change stage11-medallion-pipelines-ml`: `readiness=ready`, `status: ok`.
  - `repo.py verify --group core`: `control-plane` & `comment-ratchet` passed (`.evidence/20261129T074200857748Z/evidence.json`).
  - `pipelines/`: 24/24 passed (incl. live Sail Spark Connect & lineage check) + `ruff` + `lint-imports`.
  - `ml/`: 31/31 passed (incl. ONNX parity, conditional PUT race, zero-PUT retry guards) + `ruff` + `lint-imports`.
  - `scripts/ops/test_compose_budget.py`: 25/25 passed; `scripts/tests/test_comments.py`: 11/11 passed.
- **OCI ARM64 Live E2E (`bbbbd1f`):**
  - `compose-config` + `check_compose_budget.py static` passed (`platform-pipelines`/`platform-ml` `3.90 vCPU`, `platform-migrate-pipelines`/`platform-migrate-ml` `4.00 vCPU / 16,374,562,816 bytes <= 16.5 GB`).
  - `ci-pipelines.sh` & `ci-ml.sh` passed inside `ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim` on ARM64; `saltation/pipelines:local` and `saltation/ml:local` built on ARM64 Python 3.14.
  - Live `s11smoke` E2E proved `Iggy` -> `iggy-connect` -> `bronze.raw_bank_events` (4 rows) -> on-demand `pipelines` (Sail `v0.7.3` -> `silver.smoke_events` 4 -> `gold_dw.smoke_daily` 3 -> `ai_ready.smoke_features` 4) -> on-demand `ml` (`pyiceberg` + `PyArrowFileIO` -> `skl2onnx` -> `onnxruntime` `max_abs_diff = 9.54e-8`, `accuracy = 1.0` -> RustFS `models/` + `archives/ai_ready/<snapshot_id>/`). OCI cleaned cleanly (`cloudflared-oci-vpc` only).
- **Remaining CI Gates:** Full GitHub Actions PR-head CI (all 9 checks across `core`, `python`, `rust`, `web`, `oracle`, `GitGuardian`, `summary`) will run upon PR creation.
