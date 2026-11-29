# Plan: `python-314-unify`

## Goal

Unify all repository Python runtimes, GitHub Actions CI workflows, Docker CI wrappers, and Python package definitions (`generator/`, `loadtest/`) on **Python 3.14**, matching the OCI ARM64 host (`3.14.4`), Playdata host (`3.14.8`), and local Mac mini (`3.14.10`) while avoiding Python 3.15 ecosystem regressions.

## Scope

- `.github/workflows/repository.yml` & `.github/workflows/weekly-fresh.yml`: Update `setup-python` `python-version` from `"3.13"` to `"3.14"`.
- `scripts/dev/ci-py.sh` & `scripts/dev/ci-loadtest.sh`: Update `uv` container image from `ghcr.io/astral-sh/uv:0.8.17-python3.13-bookworm-slim` to `ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`.
- `generator/{Dockerfile,pyproject.toml,uv.lock}`: Update base image to `ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`, `requires-python = ">=3.14,<3.15"`, `target-version = "py314"`, and regenerate `uv.lock`.
- `loadtest/{Dockerfile,pyproject.toml,uv.lock}`: Update base image to `ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`, `requires-python = ">=3.14,<3.15"`, `target-version = "py314"`, and regenerate `uv.lock`.

## Verification

1. Local verification on Python 3.14.10: `uv sync --frozen`, `ruff check .`, `ruff format --check .`, `lint-imports`, `pytest -q` in both `generator/` and `loadtest/`, plus `python3 scripts/repo.py status --change python-314-unify` and `repo.py verify --group core` & `--group python`.
2. OCI ARM64 Docker build check for `generator/Dockerfile` and `loadtest/Dockerfile` on `ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim`.
3. Full GitHub Actions PR-head CI (all 9 checks including `python`, `oracle`, `control-plane`, `GitGuardian`, `summary`).
