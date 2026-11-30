#!/usr/bin/env bash
set -euo pipefail
exec python3 -B "$(dirname "$0")/candidate_harness/proof.py" "lifecycle" "$@"
