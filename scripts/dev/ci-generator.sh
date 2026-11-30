#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
run() {
  docker run --rm -v "$root/generator":/app/generator:ro \
    -v "$root/contracts":/app/contracts:ro -w /app/generator \
    -v saltation-generator-cargo-registry:/usr/local/cargo/registry \
    -v saltation-generator-cargo-target:/target -e CARGO_TARGET_DIR=/target \
    -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" rust:1.99.1-bookworm "$@"
}
case "${1:-}" in
  lint)
    run sh -ec 'rustup component add rustfmt clippy && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings'
    ;;
  test)
    run cargo test --locked
    image=$(docker build --quiet --build-arg CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" \
      -f "$root/generator/Dockerfile.rust" "$root/generator")
    test "$(docker image inspect -f '{{.Config.User}}' "$image")" = 10001:10001
    docker run --rm "$image" --help
    ;;
  *) echo "usage: $0 lint|test" >&2; exit 2 ;;
esac
