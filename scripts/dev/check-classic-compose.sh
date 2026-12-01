#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root/infra/compose"
docker compose -f classic.yml --profile bronze config --quiet
docker compose -f classic.yml -f classic-three.yml --profile bronze config --quiet
docker compose --env-file .env.example -f compose.yml -f classic.yml -f classic-bank.yml -f classic-test.yml \
  --profile '*' config --format json | python3 -c '
import json, sys
services = json.load(sys.stdin)["services"]
for name in ("bank", "bank-core", "oracle", "web", "grafana", "mongo", "kafka"):
    if services[name].get("ports"):
        raise SystemExit(f"{name} unexpectedly publishes test ports")
if set(services["bank"]["networks"]) != {"edge", "internal", "obs", "data", "core_rpc"}:
    raise SystemExit("the classic overlay disconnected Bank from a required network")
if set(services["bank-core"]["networks"]) != {"obs", "data", "core_rpc", "classic_data"}:
    raise SystemExit("the classic overlay disconnected bank-core from a required network")
if services["bank-core"]["environment"]["KAFKA_BOOTSTRAP_SERVERS"] != "kafka:9092":
    raise SystemExit("bank-core cannot discover Kafka")
'
python3 - "$root/pipelines/saltation_pipelines/bronze_yarn.py" <<'PY'
import ast
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
ast.parse(path.read_text(), filename=str(path), feature_version=(3, 10))
PY
