#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
run() {
  docker run --rm -v "$root/generator":/app/generator:ro \
    -v "$root/contracts":/app/contracts:ro -w /app/generator \
    -v saltation-generator-cargo-registry:/usr/local/cargo/registry \
    -v saltation-generator-cargo-target:/target -e CARGO_TARGET_DIR=/target \
    -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" rust:1.99.1-bookworm "$@"
}
smoke() {
  image=$(docker build --quiet --build-arg CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" \
    -f "$root/generator/Dockerfile" "$root/generator")
  test "$(docker image inspect -f '{{.Config.User}}' "$image")" = 10001:10001
  docker run --rm "$image" --help
}
case "${1:-}" in
  lint|gate)
    run sh -ec '
      rustup component add rustfmt clippy
      cargo fmt --check
      cargo clippy --locked --all-targets -- -D warnings
      if [ "$1" = gate ]; then cargo test --locked; fi
    ' sh "$1"
    if [ "$1" = gate ]; then smoke; fi
    ;;
  test)
    run cargo test --locked
    smoke
    ;;
  *) echo "usage: $0 lint|test|gate" >&2; exit 2 ;;
esac
