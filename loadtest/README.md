# Saltation transfer load tests

Run from an isolated Saltation deployment. The tool creates synthetic customers and moves synthetic funds against the unified `bank` listener (`:8080`) and its metrics listener (`:9100`). Keep all reports under ignored `.evidence/loadtest/`; Oracle performance measurements are private under [REVIEW.md](../REVIEW.md).

## Exploratory runs

Set `SALTATION_SIM_TOKEN` and `SALTATION_INTERNAL_TOKEN` to the values configured on `bank`. Native builds require Rust 1.99 or later, a C compiler, and CMake.

Smoke runs, custom rates, and single-scenario results are exploratory (`outcome: EXPLORATORY`, `passed: null`).

```sh
cargo run --release --locked --manifest-path loadtest/Cargo.toml -- \
  --bank-url http://127.0.0.1:8080 --metrics-url http://127.0.0.1:9100 \
  --report-dir .evidence/loadtest --smoke all
```

With the local Compose stack running from the repository root, build and run the same executable in the `tools` profile:

```sh
mkdir -p .evidence/loadtest
docker compose -f infra/compose/compose.yml --profile tools build loadtest
docker compose -f infra/compose/compose.yml --profile tools run --rm loadtest --smoke all
```

The image writes reports as UID/GID 10001. Remove `--smoke` for full-length windows; use `--tps` for N-1/N-2, `--steps` for N-3, and `--duration` to shorten experimental windows.

## Oracle N-5 qualification

Provide a read-only Oracle account via `SALTATION_DB_USER`, `SALTATION_DB_PASSWORD`, and `SALTATION_DB_CONNECT` (and `SALTATION_VERIFY_ORACLE_SCHEMA` if the bank schema differs from `saltation`). The account must be able to read `sim_clock`, `rollover_run`, `daily_close`, `account`, `account_transaction`, `transaction_request`, and `transfer`.

```sh
cargo run --release --locked --manifest-path loadtest/Cargo.toml -- \
  --bank-url http://127.0.0.1:8080 --metrics-url http://127.0.0.1:9100 \
  --report-dir .evidence/loadtest --qualify all
```

The qualifier runs the fixed N-1 (50 TPS / 600 s), N-2 (50 TPS / 300 s, >= 200 active senders to one receiver), and N-3 (25 / 50 / 100 / 200 TPS, 180 s each) workloads, checks server metric coverage, and reconciles Oracle ledger balances, sequences, duplicate/missing movements, and daily close after each scenario. Use `--wait-close SECONDS` to wait for normal rollover without touching the business clock.

- Exit 0 (`PASS`): full workload, server-latency, and Oracle N-5 ledger checks passed.
- Exit 1 (`FAIL`): demonstrated violation.
- Exit 2 (`INCOMPLETE`): required evidence is missing or the run could not complete.

## Private OCI Classic run

On an isolated ARM64 Classic Compose project (`saltation-classic-transfer-*`), run:

```sh
scripts/dev/it-classic-transfer.sh "$PROJECT" "$EDGE_CONTAINER" "$BANK_REVISION" \
  "$DRIVER_BINARY" "$SYNTHETIC_DATE" .evidence/loadtest/oci-classic-transfer
```
