#!/usr/bin/env bash
# Runs a Rust gate for bank/ inside the bank dev image (no host toolchain).
# Usage: scripts/dev/ci-rust.sh gate|fmt|fmt-write|clippy|test|lock
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
image="saltation/bank-dev:local"
. "$root/scripts/dev/cargo-container.sh"
docker build -q --target dev -t "$image" "$root/bank" >/dev/null
cargo_cache_capacity "$image" "$root/scripts/dev"
run() {
  cargo_container --rm -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" -v "$root/bank":/src -w /src \
    -v "$root/contracts":/contracts:ro -e CONTRACTS_DIR=/contracts \
    -v "$root/scripts/dev":/repo-scripts:ro \
    -v saltation-cargo-registry:/root/.cargo/registry -v saltation-cargo-target-guarded-v1:/target \
    "$image" "$@"
}
rust_check() {
case "${1:-}" in
  gate) rust_check fmt; rust_check clippy; rust_check test ;;
  fmt)    run cargo fmt --all --check ;;
  fmt-write) run cargo fmt --all ;;
  clippy) run python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile debug -- cargo clippy --workspace --locked --all-targets -- -D warnings ;;
  test)
    run python3 /repo-scripts/test_rust_cache.py
    python3 "$root/scripts/dev/test_rust_cache_image.py"
    bash "$root/scripts/dev/test_cargo_container.sh"
    tree="$(run cargo tree --locked -p bank-service --all-features --target all -e normal,build --prefix none --format '{p}')"
    awk '$1 ~ /^(bank|bank-core|rdkafka|rdkafka-sys|mongodb)$/ { print "Forbidden bank-service dependency:", $1 > "/dev/stderr"; exit 1 }' <<<"$tree"
    run python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile debug -- cargo test --workspace --locked --lib --bins
    run python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile debug -- cargo test --locked --test generator_lifecycle
    run python3 /repo-scripts/rust-cache.py --bank /src --contracts /contracts --profile debug -- cargo test --locked -p saltation-ids --tests
    ;;
  lock)   run cargo generate-lockfile ;;
  *) echo "usage: $0 gate|fmt|fmt-write|clippy|test|lock" >&2; exit 2 ;;
esac
}
rust_check "$@"
