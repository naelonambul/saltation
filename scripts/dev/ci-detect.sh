#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root/detect"
case "${1:-gate}" in
  lint|gate)
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    if [ "${1:-gate}" = gate ]; then cargo test --locked --all-targets; fi
    ;;
  test) cargo test --locked --all-targets ;;
  *) echo "usage: $0 lint|test|gate" >&2; exit 2 ;;
esac
