#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
image="ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim"
run() {
  docker run --rm -v "$root/pipelines":/app -w /app \
    -v saltation-uv-cache:/root/.cache/uv -e UV_PROJECT_ENVIRONMENT=/tmp/venv -e UV_LINK_MODE=copy \
    -e TZ=UTC "$image" sh -c "$*"
}
sync="uv sync --frozen --quiet"
lint="uv run --no-sync ruff check . && uv run --no-sync ruff format --check . && uv run --no-sync lint-imports"
test="uv run --no-sync pytest -q"
case "${1:-}" in
  lock) run "uv lock" ;;
  lint) run "$sync && $lint" ;;
  test) run "$sync && $test" ;;
  spark)
    spark_image="$(docker build -q "$root/pipelines")"
    docker run --rm -v "$root/pipelines:/app:ro" -e SALTATION_TEST_SPARK=1 -e SPARK_LOCAL_IP=127.0.0.1 \
      --entrypoint sh "$spark_image" -ec '
        export UV_PROJECT_ENVIRONMENT=/tmp/venv PYTHONPATH=/app PATH=/tmp/venv/bin:$PATH
        uv sync --frozen --project /app --inexact --no-install-project
        cd /tmp
        /tmp/venv/bin/pytest -q -rs /app/tests/test_bank.py::test_bank_frames /app/tests/test_bank.py::test_export_features_manifest_and_collision --junitxml=/tmp/spark.xml
        python -c "import xml.etree.ElementTree as ET; cases = ET.parse(\"/tmp/spark.xml\").findall(\".//testcase\"); assert len(cases) == 2 and all(case.find(\"skipped\") is None for case in cases)"
      '
    ;;
  gate) run "$sync && $lint && $test" ;;
  *) echo "usage: $0 gate|lock|lint|test|spark" >&2; exit 2 ;;
esac
