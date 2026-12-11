#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
image="ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim"
run() {
  docker run --rm -v "$root/ml":/app -w /app \
    -v "$root/bank/crates/saltation-ids/tests/fixtures":/ids-fixtures:ro -e SALTATION_IDS_FIXTURES=/ids-fixtures \
    -v saltation-uv-cache:/root/.cache/uv -e UV_PROJECT_ENVIRONMENT=/tmp/venv -e UV_LINK_MODE=copy \
    "$image" sh -c "$*"
}
sync="uv sync --frozen --quiet"
lint="uv run --no-sync ruff check . && uv run --no-sync ruff format --check . && uv run --no-sync lint-imports"
test="uv run --no-sync pytest -q"
case "${1:-}" in
  lock) run "uv lock" ;;
  lint) run "$sync && $lint" ;;
  test) run "$sync && $test" ;;
  gate) run "$sync && $lint && $test" ;;
  *) echo "usage: $0 gate|lock|lint|test" >&2; exit 2 ;;
esac
