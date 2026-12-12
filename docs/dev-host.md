# Development host

How to build, run and test Saltation. Local development and the self-hosted Oracle CI runner run on the owner's Mac (Apple Silicon, arm64); the OCI ARM64 host runs the live Classic + Security stack. Core component toolchains run in containers, so a host needs Docker (with the Compose and Buildx plugins), Git, Bash and Python 3; optional `detect/` checks (`scripts/dev/ci-detect.sh`) invoke host Cargo directly.

## Mac prerequisites

```sh
brew install colima docker docker-compose docker-buildx
colima start --cpu 6 --memory 10 --disk 100
```

Docker must find the Homebrew CLI plugins: `~/.docker/config.json` contains `"cliPluginsExtraDirs": ["/opt/homebrew/lib/docker/cli-plugins"]`.

## Classic ML baselines

Use Bash `dc` from [Classic rollout](oci-classic-rollout.md) (which already includes `-f infra/compose/security.yml` when Snort is active; omit `-f infra/compose/security.yml` and `--security` when running without Snort). After exporting the pinned Parquet snapshot (see the [batch phase handoff](oci-classic-rollout.md#batch-phase) for `lake.silver.security_features_1m`), stop Bronze, Hadoop/YARN and load drivers. One operator serializes all jobs. Set `PROJECT` to the project name, use absolute paths for `INPUT` (Parquet exports under `fds/` or `ids/`, plus `labels.json`) and `OUTPUT` (writable by UID 10001), and list actual connectors or set `peers=(--no-external-connectors)`.

```bash
peers=(--external-connector saltation-edge)
security=(--security)   # set to () when security.yml is not active
ml() {
  python3 scripts/ops/check_compose_budget.py runtime --classic "${security[@]}" \
    --project "${PROJECT:?}" --plan-driver ml "${peers[@]}" &&
  "${dc[@]}" -p "$PROJECT" --profile ml run --rm --no-deps -v "${INPUT:?}:/inputs:ro" -v "${OUTPUT:?}:/outputs" ml "$@"
}
ml fds-baseline --snapshot-dir /inputs/fds --model-version V1 --output-dir /outputs &&
  ml ids-baseline --snapshot-dir /inputs/ids --labels /inputs/labels.json \
    --split-cutoff "${ISO_CUTOFF:?}" --snapshot-id "${SNAPSHOT_ID:?}" --model-version V2 --output-dir /outputs
```

Use the matching UTC ISO cutoff and the `lake.silver.security_features_1m` snapshot ID from the Silver publication manifest. For fixtures, replace `--snapshot-id` with `--fixture-id`. Check outputs.

## Oracle image

Oracle Database 19c Enterprise Edition is built locally from Oracle's official scripts and never published. The installation zip is downloaded by the owner after accepting Oracle's license.

```sh
ORACLE_ZIP=/path/to/LINUX.ARM64_1919000_db_home.zip infra/oracle/build.sh   # saltation/oracle-ee:19.19
infra/oracle/smoke.sh                                                        # prints the N-7 settings
```

See `infra/oracle/README.md`. To use the image on the OCI host:

```sh
docker save saltation/oracle-ee:19.19 | ssh oracle docker load
```

## Run the stack locally

```sh
cp infra/compose/.env.example infra/compose/.env    # then replace every value
docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile local up -d --build --wait
```

The first Oracle start creates the database and takes 10 to 20 minutes. Then:

| What | Where |
|---|---|
| Mobile web app | http://localhost:8088 |
| Bank service listener | http://127.0.0.1:8080 (`/healthz` liveness, `/readyz` readiness) |
| Bank service metrics | http://127.0.0.1:9100 (`/metrics`) |
| Grafana (admin, `GRAFANA_ADMIN_PASSWORD`) | http://127.0.0.1:3000, dashboard "Saltation bank" |
| Oracle Database 19c EE | `127.0.0.1:1521` (`ORACLE_PUBLISH`) |
| MongoDB | `127.0.0.1:27017` (`MONGO_PUBLISH`) |
| Detect A2UI service (optional `detect.yml`) | `http://127.0.0.1:3001` (`DETECT_PUBLISH`, `/healthz`) |
| Admin triage dev UI (`@saltation/admin`) | `http://127.0.0.1:5174` (proxies `/detect-api` to `:3001`) |

Optional `detect/` & Admin: add `-f infra/compose/detect.yml --profile detect` (bundled `/etc/saltation/model`, mock defaults; live OpenAI requires `DECISION_PROVIDER`/`LLM_PROVIDER`, `OPENAI_API_KEY`, and `*_LIVE_APPROVED_SYNTHETIC=true` + `*_APPROVED_INPUT_SHA256`; OpenAI-compat uses `LLM_BASE_URL`/`LLM_MODEL`). Container `web` serves mobile only; run `pnpm --dir web --filter @saltation/admin dev` locally. [Evaluation](detect-llm-evaluation.md).

Loki and Prometheus are private to internal Docker networks. `bank` runs as a single modular-monolith process (serving `/healthz` and `/readyz` on `:8080` and `/metrics` on `:9100`).

Seed customers and drive normal activity:

```sh
compose="docker compose -f infra/compose/compose.yml --env-file infra/compose/.env"
$compose --profile tools run --rm generator seed --customers 1000
$compose --profile tools run --rm generator run-normal --minutes 10 --rate 5
```

## Checks

Run the native checks listed in the [repository workflow](../.github/workflows/repository.yml).

| Group | Command | Needs |
|---|---|---|
| `rust` | `scripts/dev/ci-rust.sh fmt\|clippy\|test` | Docker |
| `rust` (generator) | `scripts/dev/ci-generator.sh lint\|test` | Docker |
| `rust` (loadtest) | `scripts/dev/ci-loadtest.sh lint\|test` | Docker |
| `rust` (detect, local-only) | `scripts/dev/ci-detect.sh gate` | Host Cargo (not yet in `repository.yml`) |
| `web` | `scripts/dev/ci-web.sh lint\|typecheck\|test\|build` | Docker |
| `python` (ops/policy) | `python3 -m unittest discover -s scripts/tests -p 'test_*.py'` (local extra: `python3 scripts/sql_fmt.py --check .`) | Python 3 |
| `python` (pipelines) | `scripts/dev/ci-pipelines.sh lint\|test` | Docker |
| `python` (ml) | `scripts/dev/ci-ml.sh lint\|test` | Docker |
| `oracle` | `scripts/dev/it-oracle.sh all-with-browser-dates`, Compose config & budget checks | Docker and the `saltation/oracle-ee:19.19` image |

`scripts/dev/it-oracle.sh` runs Oracle and MongoDB in a separate Compose project (`saltation-it`). Its credentials live in `$SALTATION_IT_DIR` (default `~/.cache/saltation-it`) and its per-host lock lives in `~/.cache/$project/lock`, outside the checkout, so the test database is created once and reused: a typical run skips database creation. The volumes are recreated when the env file is new, when `--fresh` is given, when the setup key changes, or when the database volumes are not the ones this state created (for example volumes recreated by an older version of the script). Each run resets the schema and `bank_logs.events`, stops application containers (including `alloy`) before pruning `/var/log/saltation/app*.log` and stale Alloy `positions.yml` files, and holds the per-host lock. To recover by hand, run `scripts/dev/it-oracle.sh all --fresh` or delete the state directory. It accepts a single target — for example `mongo-users`, `migrations`, `backfill`, `db-pool`, `listeners`, `auth`, `accounts`, `transfers`, `payees`, `outcomes`, `inbound`, `password_reset`, `deposits`, `loans`, `mydata-tier1`, `mydata-tier2`, `outbox`, `outbox-outage` (stops MongoDB for 120 s during load; about 5 minutes), `observability`, `generator-scenarios`, `browser-dates`, `e2e`, `all`, or `all-with-browser-dates` (see the script's case dispatch for the complete list). `--fresh` recreates its volumes.

`all` runs, in order: `mongo-users`; `migrations` (a reset schema, so the bank is in backfill mode); the ordinary suites (including `mydata-tier1` and `mydata-tier2`); `backfill` (resets the schema again, crosses business dates with the day rollover and ends in live mode); the ordinary suites again, now in live mode; isolated `db-pool` checks; `observability` (verifies `200` on `bank:8080/healthz`, `bank:8080/readyz`, and `web:8088/healthz`, `404` on `/core/v1/healthz`, `job="bank"` metrics in Prometheus and logs in Loki, and the Grafana dashboard); and `generator-scenarios`. `all-with-browser-dates` (used by the `oracle` CI job) adds `browser-dates` inside the same Oracle/Mongo lifetime while keeping standalone `all` and `browser-dates` targets available. A single target such as `scripts/dev/it-oracle.sh loans` runs one suite. `e2e` is run on demand and is not part of `all`. It seeds ATM terminals and runs `atm-smoke` after normal activity: wrong PIN, session start, withdrawal, deposit, balance and session replacement. The checks prove Oracle cash postings and session state, relay delivery with terminal coordinates on ATM events, and no PIN or token fields in the bank’s daily `app.YYYY-MM-DD.log` files (mounted read-only).

### Request outcomes

Every eligible request to the bank's API on the Service listener leaves exactly one `request.completed` event, with the route template, method, HTTP status, response codes and duration. A handler that commits a state change writes it in that transaction; the request middleware writes it for every other response (reads, rejections before the handler, unknown paths, replays). `/healthz`, `/readyz`, `/metrics`, `/internal/**`, and browser preflights are not recorded as public request outcomes.

If the event cannot be stored, the request fails with a retryable `503` and its transaction is rolled back. The counter `bank_request_outcomes_unrecorded_total` counts requests that ended without a stored outcome: those, and requests answered `503` while a day rollover held the clock. A client that retries with the same request ID is recorded then.

Rejected attempts at a money-moving operation (idempotency conflict, `401`, `403`, a reused request ID) are rows of `TRANSACTION_REQUEST` with status `REJECTED` and no idempotency key. `scripts/dev/it-oracle.sh outcomes` runs the suite that proves all of this.

### Simulated clock

A new database starts in backfill mode with business time frozen at first start. The local stack and `e2e` switch to live with the generator before driving activity:

```
docker compose --profile tools run --rm generator seed-parties --counterparties 50
docker compose --profile tools run --rm generator clock live
```

`clock show` prints the mode, the business time and the last business date whose rollover finished. In backfill mode `clock set <RFC 3339 time>` and `clock advance <seconds>` move business time forward, rolling every business date they leave (maturities, dormancy, daily close); `clock set` may move it back only while the bank has no customer. `clock live` is one-way and does nothing when the bank is already live.

## Self-hosted Oracle runner on macOS

The full CI route runs the `oracle` job on `[self-hosted, macOS, ARM64, saltation-oracle]`. The owner registers a macOS ARM64 runner from **Settings → Actions → Runners**, adds the `saltation-oracle` label, and runs `./svc.sh install` and `./svc.sh start` as the macOS runner user. Require approval for all outside collaborators under **Settings → Actions → General** before allowing fork workflows onto the runner.

Install Colima, Docker CLI, Git, Bash, Python, and Homebrew coreutils for the runner user. Load the local `saltation/oracle-ee:19.19` image into Colima as described above. On the runner host, restore the executable start and completion scripts and set their absolute paths in the runner's `.env`.

```dotenv
DOCKER_CONTEXT=colima
CARGO_BUILD_JOBS=1
ACTIONS_RUNNER_HOOK_JOB_STARTED=/absolute/path/to/hook-job-started.sh
ACTIONS_RUNNER_HOOK_JOB_COMPLETED=/absolute/path/to/saltation-job-completed.sh
```

- The start hook takes the shared Colima lifecycle lock, starts Colima if needed, waits for `docker --context colima info`, and checks the Oracle image. Startup and readiness waits are bounded.
- The completion hook takes the same lock and checks for running containers and other runner workers or Docker/build clients, excluding its own worker. If the lock is busy, a probe fails, or another workload is active, leave Colima running. Otherwise run a bounded `colima stop`. The stop preserves images and volumes. The next job starts Colima again.
- After editing `.env`, wait until the runner is idle, then run `./svc.sh stop` and `./svc.sh start` from its directory. Check **Set up runner** and **Complete runner** in Actions. After an idle cleanup, `colima list` on the runner host should show `Stopped`. If the service is offline, full Oracle jobs wait for the runner.

## CI

`repository.yml` runs `guardrails`, `identity`, product (`rust`, `web`, `python`, `oracle`), and `summary` checks. Full Rust, web, and Python checks run on GitHub-hosted runners. Full Oracle checks use the Mac runner. The docs-only route skips product verification and uses a GitHub-hosted runner for the Oracle routing check. Workflow edits follow the owner push procedure in [host setup](host-setup.md#workflow-changes).

`weekly-fresh.yml` shares the Mac runner and database lock. It runs the Oracle suite with fresh volumes and then browser date checks on `main` every Sunday at 04:00 KST (Saturday 19:00 UTC). Ordinary Oracle jobs reuse the warm database. The owner can dispatch `gh workflow run weekly-fresh.yml` and view results in Actions. The weekly job runs outside the required PR summary.

## OCI ARM resource budget

The shared Ampere A1 host has 4 vCPU and 24 GB RAM. Saltation's N-7 CPU ceiling includes the active server, observability services, any Saltation connector and the single active one-off job. On A1 one OCI OCPU represents one vCPU. On OCI x86 Compute one OCPU represents two vCPUs. In both cases, Docker CPU quotas are expressed in guest logical CPU equivalents. [Oracle Compute Shapes](https://docs.oracle.com/en-us/iaas/Content/Compute/References/computeshapes.htm)

Before changing the shared deployment, render the checked-in phase budgets:

```sh
python3 scripts/ops/check_compose_budget.py static
```

The matrix reserves 0.15 vCPU and 128 MiB for a connector. Audit the actual Docker context before any one-off launch and again while it runs. Use the connector inventory for the project. The runtime audit requires the full server inventory. Use `--plan-driver SERVICE` before the launch to include the proposed quota and reject an existing one-off. Pass `--effective` on the Linux Docker host to read the applied cgroup v2 quota, memory limit, and CPU set.

```sh
python3 scripts/ops/check_compose_budget.py runtime --external-connector saltation-edge
```

Replace `saltation-edge` with the actual container name or ID. Repeat the option for multiple external connectors, or use `--no-external-connectors` when there are none. Keep `generator`, `loadtest`, `bronze`, and `ml` mutually exclusive and serialize their preflights and launches through the shared operator session. Use the fresh OCI generator command below for new generator runs. For load tests, use `docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile tools run --rm --no-deps loadtest ...`. With a containerized load driver, create `.evidence/loadtest` with private permissions and ownership matching the container user (UID and GID 10001), or use Compose `run --user "$(id -u):$(id -g)"` with a private operator-owned directory. A passing quota snapshot does not establish N-8 health. Record lifecycle, restart and health evidence for the run separately.

### Fresh synthetic generator runs on OCI ARM64

For new run IDs, use a dedicated synthetic bank and its running project, environment file and overlays. Clear `SALTATION_OCI_GENERATOR_IMAGE` in the shell and env file to use the pinned digest.

```bash
project=saltation
connector=saltation-edge
qualified_generator='127.0.0.1:38078/saltation/generator@sha256:89df512db19149f9ebf77e6635ae7e7e51271a8801d6450078a0da0793856646'
stack_compose=(docker compose -p "$project" --env-file infra/compose/.env
  -f infra/compose/compose.yml --profile local --profile tools)
oci_generator() {
  "${stack_compose[@]}" -f infra/compose/oci-generator.yml "$@"
}
docker image inspect --format '{{.Os}}/{{.Architecture}} {{json .RepoDigests}}' \
  "$qualified_generator"
```

The image reference names the loopback registry used to transfer the qualified linux/arm64 manifest from the Mac mini. Confirm the digest is cached before launch. If the cache is missing, recover the same manifest and layers from the private registry or the Mac mini's `saltation/generator:rust-candidate-mac` image. Verify the source manifest digest before transferring it, then pull by digest on OCI and confirm the loaded platform and reference.

Use the active OCI project name and connector inventory. Hold the shared operator session through job exit. Set `RUN_ID` and `FIRST_DATE` for the fresh fixture. This example uses the nine-day acceptance workload's customer count and scenario quotas. The launch leaves a named container available for the active audit.

```sh
python3 scripts/ops/check_compose_budget.py runtime --effective --project "$project" \
  --plan-driver generator --external-connector "$connector" &&
  oci_generator run -d --pull never --no-deps --name "$project-generator" generator \
    run-backfill --run-id "${RUN_ID:?}" --first "${FIRST_DATE:?}" \
    --days 9 --customers 20000 --normal \
    --annual-quotas '{"A":2,"B":2,"C":2,"D":1,"E":2,"F":2,"G":2,"lookalike":7}'
python3 scripts/ops/check_compose_budget.py runtime --effective --project "$project" \
  --external-connector "$connector"
docker logs --follow "$project-generator"
docker wait "$project-generator"
```

Run the active audit as soon as the driver starts. If either audit fails, inspect the applied limits. Compose can round the Docker CPU metadata below the actual cgroup quota. For example, qualification found Oracle at `1049999936` NanoCpus for the regular layout's configured 1.05 vCPU. If inspection identifies this discrepancy, use the guarded command below while the affected containers are running and repeat the audit. It checks each project container's kernel quota against its rendered Compose limit before updating Docker metadata. If the failure persists, stop any active driver and correct the limits before retrying.

```bash
budget_evidence=$(mktemp -d)
python3 -B generator/tests/default_qualification/evidence.py normalize-cpu "$budget_evidence" \
  "$project" "${stack_compose[@]}"
```

Record the exit code and evidence before removing the exited driver with `docker rm "$project-generator"`.
