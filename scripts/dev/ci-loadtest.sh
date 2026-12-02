#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
export CARGO_BUILD_JOBS=1
run() {
  docker run --rm -e CARGO_BUILD_JOBS -v "$root/loadtest":/app:ro -w /app \
    -v saltation-loadtest-cargo-registry:/usr/local/cargo/registry \
    -v saltation-loadtest-cargo-target:/target -e CARGO_TARGET_DIR=/target \
    rust:1.99.1-bookworm sh -ec '
      if ! command -v cmake >/dev/null; then
        apt-get update -qq
        apt-get install -y --no-install-recommends cmake
      fi
      exec "$@"
    ' sh "$@"
}
case "${1:-}" in
  lint)
    run sh -ec 'rustup component add rustfmt clippy && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings'
    ;;
  test)
    run cargo test --locked
    image=$(docker build --build-arg CARGO_BUILD_JOBS --quiet "$root/loadtest")
    docker run --rm -e CARGO_BUILD_JOBS "$image" --help
    ;;
  *) echo "usage: $0 lint|test" >&2; exit 2 ;;
esac
