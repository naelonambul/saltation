# Plan — `docs-refresh-post-refactor`

## Goal

Synchronize the repository's living documentation (`README.md`, `README.ko.md`, `docs/dev-host.md`, `docs/agent-testing.md`, `generator/README.md`, `infra/lab/README.md`) with the current implemented state on `main` (`891ae5c`) after the CI speedup PRs (`#114`–`#116`) and the 8-phase post-Core-split refactoring and qualification work (`#111`–`#113`, `#117`–`#121`). Historical point-in-time reports under `docs/` and the root `intent.md`/`spec.md` baseline are left untouched.

> **Baseline discrepancy surfaced for owner visibility**: `spec.md` § F-52 already describes the single Rust `saltation-gen` generator, while `spec.md`'s stack summary still mentions Python for the generator. This change updates living docs to match the implemented Rust generator and records the discrepancy in `review.md` so any root `spec.md` reconciliation happens in a separately authorized baseline change.

## Scope

Allowed write scope:
- `README.md`
- `README.ko.md`
- `docs/dev-host.md`
- `docs/agent-testing.md`
- `generator/README.md`
- `infra/lab/README.md`
- `changes/docs-refresh-post-refactor/**`

## Implementation Steps

1. **`README.md` and `README.ko.md`**:
   - Replace legacy Python generator badge, diagram label, and repository layout description with the single Rust `saltation-gen` generator (including resumable `generator-mydata` via `RecoveryJournal` and `--recover-exited-owner`).
   - Update feature narrative links from legacy `bank/src/...` paths to owning workspace crates (`bank/crates/core/`, `bank/crates/service/`, `bank/crates/common/`).
   - Update the Service route/listener table to include MyData (`/mydata/v1/**`) and product route families (`/savings/v1/**`, `/pension/v1/**`, `/insurance/v1/**`, `/investment/v1/**`, `/installment/v1/**`), distinguish `/healthz` (liveness) from `/readyz` (readiness), and distinguish Compose `${SALTATION_CORE_PRODUCT_SIGNING_KEY:?}` startup interpolation from runtime `503` readiness checks (`/core/v1/healthz` with `X-Core-Token` and Service `/readyz`).
   - Update the architecture diagram and observability narrative for separated Compose telemetry (`job="bank"` on `/var/log/saltation/app*.log` & `bank:9100`; `job="bank-core"` on `/var/log/saltation/core/app*.log` & `bank-core:9100`).
   - Update the repository layout tree for the 4-member `bank/` Cargo workspace (`bank-common`, `bank-core`, `bank-service`, root `bank`), migrations `0001..0031`, `contracts/openapi/mydata.yaml`, and `cargo tree -p bank-service` boundary gate.
   - Extend the fraud & ground-truth section to cover MyData M1–M4 scenario labels alongside A–G and benign lookalikes.
   - Update the Verification & Checks table (`oracle-integration` runs `scripts/dev/it-oracle.sh all-with-browser-dates`, plus `compose-classic-config`, `compose-budget`, `ops-*`, `loadtest-*`, `pipelines-*`, `ml-*`, `lld` + `debug = "line-tables-only"`, and `CARGO_BUILD_JOBS=4` passed to the GitHub-hosted `rust` job container vs default `1` in `ci-rust.sh`).
   - Update the Delivery Roadmap accurately: cite MyData Tier 1/2 (`#110` and prior feature PRs) separately from the post-Core-split refactoring, CI speedup, and qualification milestones (`#111`–`#121`).

2. **`docs/dev-host.md`**:
   - Replace stale "generator listener (8081)" and inaccurate unpublished-port claims with accurate base Compose loopback bindings (`web` `:8088`, `bank` `:8080`, `bank` metrics `:9100`, `grafana` `:3000`, `oracle` `:1521`, `mongo` `:27017`; private `bank-core` `:8082` RPC / `:9100` metrics, Loki, Prometheus) and note `SALTATION_CORE_PRODUCT_SIGNING_KEY` is required by Compose interpolation (`:?`) and verified by split-role runtime readiness (`/core/v1/healthz` with `X-Core-Token`, `/readyz`).
   - Update `Request outcomes` to describe eligible requests on the Service listener (rather than "either listener") so private Core RPC is not implied to participate in public API request auditing.
   - Update `Checks` and `scripts/dev/it-oracle.sh` documentation for `all-with-browser-dates`, `mydata-tier1` / `mydata-tier2`, `reset_schema` stopping `alloy` and pruning `/var/log/saltation/app*.log`, `/var/log/saltation/core/app*.log`, and Alloy `positions.yml`, and `observability` verifying separated `job="bank"` / `job="bank-core"` telemetry and private Core RPC (`404` on public port).
   - Update `CI` (`CARGO_BUILD_JOBS=4` supplied to the GitHub-hosted `rust` job container, default `1` in `ci-rust.sh`, `lld` + `debug = "line-tables-only"`) and `Resume` (`generator-mydata` `--resume` and `--recover-exited-owner`).

3. **`docs/agent-testing.md`**:
   - Update the `repo.py verify --full` row to note that `oracle-integration` runs `all-with-browser-dates` (single Oracle/Mongo lifetime) and distinguish `/healthz` (liveness) from `/readyz` (split-role Oracle + Core RPC + signing-key readiness).

4. **`generator/README.md`**:
   - Fix the broken build recipe (which currently invokes `generator/Dockerfile` for Python and references the removed `generator/Dockerfile.rust`): provide the current Rust `saltation-gen` build command (`generator/Dockerfile`) and mark the Python reference comparison as historical using a separate checkout of `0a4bdf195e88f00976673856e7c39dc99de701af`.
   - Document `generator-mydata` resumability (`--resume`, `--recover-exited-owner <OWNER>`, `RecoveryJournal` kind `"generator-mydata"`, and `generator/tests/mydata_driver.rs`).
   - Generalize the example `repo.py verify --change <id> --full` command.

5. **`infra/lab/README.md`**:
   - Document `core_product_signing_key` in `~/.config/saltation-lab/secrets.yml` as required for split-role runtime readiness (`saltation-bank-core.service` `/core/v1/healthz` with `X-Core-Token` and `saltation-bank.service` `/readyz` fail closed with `503` if missing or blank).
   - Preserve native lab specifics (`127.0.0.1:9101` Core metrics and `/var/log/saltation-core` log directory) while noting separated Service vs Core telemetry (`job="bank"` vs `job="bank-core"` in Compose).

## Constraints

- Preserve accurate claims backed by current repository source.
- Never disclose measured Oracle Database performance timings, throughput, latency, wait stats, or execution-plan/buffer statistics in living docs, `review.md`, or PR text (`REVIEW.md`).
- Do not modify root `intent.md`, root `spec.md`, historical reports, or any product/script code.

## Expected byproducts and cleanup

- Local verification writes untracked evidence directories under `.evidence/<timestamp>/` (retained locally, never committed).
- Colima is started only for full Docker/Oracle verification and stopped immediately afterward.

## Verification

1. On the clean implementation commit:
   - `python3 scripts/repo.py status --change docs-refresh-post-refactor`
   - `python3 scripts/oracle_pr_route.py --local-change docs-refresh-post-refactor` (expected: `full`, because root/subdir READMEs are outside `docs/`)
   - `python3 scripts/repo.py verify --change docs-refresh-post-refactor --full` (26/26 passing, zero `failed`/`blocked`/`not-run`)
2. Independent read-only review (`gpt-6.2-astra --effort low`) recorded in `changes/docs-refresh-post-refactor/review.md` (including the `spec.md` baseline discrepancy note).
3. After committing `review.md`, re-run `python3 scripts/repo.py verify --change docs-refresh-post-refactor --full` on the final PR HEAD commit and report both evidence paths.
