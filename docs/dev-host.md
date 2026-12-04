# Development host

How to build, run and test Saltation. Stage 1 develops on the owner's Mac (Apple Silicon, arm64). The OCI host (arm64) runs the self-hosted CI runner for the Oracle integration checks, and later the stack itself (stage 6). Every toolchain runs in a container, so a host needs only Docker (with the Compose and Buildx plugins), Git, Bash and Python 3.

## Mac prerequisites

```sh
brew install colima docker docker-compose docker-buildx
colima start --cpu 6 --memory 10 --disk 100
```

Docker must find the Homebrew CLI plugins: `~/.docker/config.json` contains `"cliPluginsExtraDirs": ["/opt/homebrew/lib/docker/cli-plugins"]`.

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

`bank-core` RPC (`:8082`), `bank-core` metrics (`:9100`), Loki, and Prometheus are private to internal Docker networks. In `infra/compose/compose.yml`, `SALTATION_CORE_RPC_TOKEN` and `SALTATION_CORE_PRODUCT_SIGNING_KEY` are required via `:?` interpolation (an unset or empty value fails Compose startup before containers launch); at runtime in split-role mode, `/core/v1/healthz` (authenticated with `X-Core-Token`) and Service `/readyz` also fail closed with `503` if `SALTATION_CORE_PRODUCT_SIGNING_KEY` is missing or blank.

Seed customers and drive normal activity:

```sh
compose="docker compose -f infra/compose/compose.yml --env-file infra/compose/.env"
$compose --profile tools run --rm generator seed --customers 1000
$compose --profile tools run --rm generator run-normal --minutes 10 --rate 5
```

## Checks

Registered in `checks.json`; run them all with `python3 scripts/repo.py verify --change <id> --full`.

| Group | Command | Needs |
|---|---|---|
| `rust` | `scripts/dev/ci-rust.sh fmt\|clippy\|test` | Docker |
| `web` | `scripts/dev/ci-web.sh lint\|typecheck\|test\|build` | Docker |
| `rust` (generator) | `scripts/dev/ci-generator.sh lint\|test` | Docker |
| `oracle` | `scripts/dev/it-oracle.sh all-with-browser-dates`, Compose config & budget checks | Docker and the `saltation/oracle-ee:19.19` image |

`scripts/dev/it-oracle.sh` runs Oracle and MongoDB in a separate Compose project (`saltation-it`). Its credentials and lock live in `$SALTATION_IT_DIR` (default `~/.cache/saltation-it`), outside the checkout, so the test database is created once and reused: a typical run skips database creation. The volumes are recreated when the env file is new, when `--fresh` is given, or when the setup key changes (a hash of `infra/oracle/setup/*`, `infra/mongo/init/*`, `infra/oracle/build.sh` and the Oracle image ID), or when the database volumes are not the ones this state created (for example volumes recreated by an older version of the script). Each run resets the schema and `bank_logs.events`, stops application containers (including `alloy`) before pruning `/var/log/saltation/app*.log`, `/var/log/saltation/core/app*.log`, and stale Alloy `positions.yml` files, and holds a per-host lock. To recover by hand, run `scripts/dev/it-oracle.sh all --fresh` or delete the state directory. It accepts a single target — for example `mongo-users`, `migrations`, `backfill`, `db-pool`, `listeners`, `auth`, `accounts`, `transfers`, `payees`, `outcomes`, `inbound`, `password_reset`, `deposits`, `loans`, `mydata-tier1`, `mydata-tier2`, `outbox`, `outbox-outage` (stops MongoDB for 120 s during load; about 5 minutes), `observability`, `generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios`, `generator-lifecycle`, `browser-dates`, `e2e`, `all`, or `all-with-browser-dates` (see the script's case dispatch for the complete list). `--fresh` recreates its volumes.

`all` runs, in order: `mongo-users`; `migrations` (a reset schema, so the bank is in backfill mode); the ordinary suites (including `mydata-tier1` and `mydata-tier2`); `backfill` (resets the schema again, crosses business dates with the day rollover and ends in live mode); the ordinary suites again, now in live mode; isolated `db-pool` checks; `observability` (verifies `200` on `bank:8080/healthz`, `bank:8080/readyz`, and `web:8088/healthz`, `404` on public `bank:8080/core/v1/healthz`, separated `job="bank"` and `job="bank-core"` metrics in Prometheus and logs in Loki, and the Grafana dashboard); and the five generator proof suites (`generator-bc`, `generator-cards`, `generator-behavior`, `generator-scenarios`, `generator-lifecycle`). `all-with-browser-dates` (used by the registered `oracle-integration` check) adds `browser-dates` inside the same Oracle/Mongo lifetime while keeping standalone `all` and `browser-dates` targets available. A single target such as `scripts/dev/it-oracle.sh loans` runs one suite. `e2e` is run on demand and is not part of `all`. It seeds ATM terminals and runs `atm-smoke` after normal activity: wrong PIN, session start, withdrawal, deposit, balance and session replacement. The checks prove Oracle cash postings and session state, relay delivery with terminal coordinates on ATM events, and no PIN or token fields in the bank’s daily `app.YYYY-MM-DD.log` files (mounted read-only).

### Request outcomes

Every eligible request to the bank's API on the Service listener leaves exactly one `request.completed` event, with the route template, method, HTTP status, response codes and duration. A handler that commits a state change writes it in that transaction; the request middleware writes it for every other response (reads, rejections before the handler, unknown paths, replays). `/healthz`, `/readyz`, `/metrics`, `/internal/**`, browser preflights, and private Core RPC calls are not recorded as public request outcomes.

If the event cannot be stored, the request fails with a retryable `503` and its transaction is rolled back. The counter `bank_request_outcomes_unrecorded_total` counts requests that ended without a stored outcome: those, and requests answered `503` while a day rollover held the clock. A client that retries with the same request ID is recorded then.

Rejected attempts at a money-moving operation (idempotency conflict, `401`, `403`, a reused request ID) are rows of `TRANSACTION_REQUEST` with status `REJECTED` and no idempotency key. `scripts/dev/it-oracle.sh outcomes` runs the suite that proves all of this.

### Simulated clock

A new database starts in backfill mode with business time frozen at first start. The local stack and `e2e` switch to live with the generator before driving activity:

```
docker compose --profile tools run --rm generator seed-parties --counterparties 50
docker compose --profile tools run --rm generator clock live
```

`clock show` prints the mode, the business time and the last business date whose rollover finished. In backfill mode `clock set <RFC 3339 time>` and `clock advance <seconds>` move business time forward, rolling every business date they leave (maturities, dormancy, daily close); `clock set` may move it back only while the bank has no customer. `clock live` is one-way and does nothing when the bank is already live.

## Self-hosted runner on the OCI host (owner)

The `oracle` group needs the locally built Oracle image, which GitHub-hosted runners do not have, so its CI job runs on a self-hosted runner on the OCI host. Registration needs an owner token, so the owner runs these steps.

1. Load the Oracle image on the host (see above), and confirm `docker`, `git`, `bash` and `python3` work for the runner's user, which must be in the `docker` group. Docker access is root-equivalent on that host.
2. In the repository: **Settings → Actions → General → Fork pull request workflows from outside collaborators → Require approval for all outside collaborators**. Code from forks must never run on the host without the owner's approval.
3. In the repository: **Settings → Actions → Runners → New self-hosted runner**, choose **Linux** and **ARM64**, and run the download and `./config.sh` commands shown there on the host, in `~/actions-runner`, adding the labels:

   ```sh
   ./config.sh --url https://github.com/naelonambul/saltation --token <TOKEN> \
     --name oci-saltation --labels saltation-oracle --work _work --unattended
   sudo ./svc.sh install && sudo ./svc.sh start
   ```

4. The job selects it with `runs-on: [self-hosted, linux, ARM64, saltation-oracle]`. Stop the service (`sudo ./svc.sh stop`) to take the runner offline; the `oracle-integration` job then stays queued and the `summary` check does not pass, so nothing merges unverified.
5. Remove it with `./config.sh remove --token <TOKEN>`.

## CI

`.github/workflows/repository.yml` runs `control-plane-tests` (invoking `python3 scripts/tests/run.py` directly), `status`, `identity`, `rust`, `web`, `python`, `oracle`, and `summary`. On the `full` route, `rust`, `web`, and `python` run `python3 scripts/repo.py verify --full --group <group>` on GitHub-hosted runners and `oracle` runs on the self-hosted `saltation-oracle` runner; on the `docs-only` route (qualifying files under `docs/`), the product jobs skip full group verification and `oracle` runs on `ubuntu-latest`. `scripts/dev/ci-rust.sh` defaults to `CARGO_BUILD_JOBS=1` (with Linux GNU `lld` linking and `[profile.dev] debug = "line-tables-only"`) and enforces the `bank-service` crate boundary via `cargo tree`; the GitHub-hosted `rust` job passes `CARGO_BUILD_JOBS=4` into its container. Changes to the workflow file are pushed by the owner (`docs/host-setup.md`, "Workflow changes").

`.github/workflows/weekly-fresh.yml` runs `scripts/dev/it-oracle.sh all --fresh` on the same runner, against `main`, every Sunday at 04:00 KST (Saturday 19:00 UTC). It proves that database creation and the whole suite still work from empty volumes, which the reused test database of ordinary runs would hide. The owner can start it by hand with `gh workflow run weekly-fresh.yml`; results are the workflow's runs in the Actions tab, and GitHub emails a failed run to the owner. It is not part of `summary`, so it never blocks a pull request. It shares the runner's test database and lock with the `oracle` job of pull requests: one waits for the other, and the next `oracle` job reuses the database the weekly run leaves behind. GitHub disables scheduled workflows after 60 days without repository activity; the owner re-enables it in the Actions tab.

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

Replace `saltation-edge` with the actual container name or ID. Repeat the option for multiple external connectors, or use `--no-external-connectors` when there are none. Keep `generator`, `loadtest`, `pipelines`, and `ml` mutually exclusive and serialize their preflights and launches through the shared operator session. Use the fresh OCI generator command below for new generator runs. For load tests, use `docker compose --profile tools run --rm --no-deps loadtest ...`. With a containerized load driver, create `.evidence/loadtest` with private permissions and ownership matching the container user (UID and GID 10001), or use Compose `run --user "$(id -u):$(id -g)"` with a private operator-owned directory. A passing quota snapshot does not establish N-8 health. Record lifecycle, restart and health evidence for the run separately.

### Fresh synthetic generator runs on OCI ARM64

Use the qualified Rust image for new run IDs on a dedicated synthetic bank. Use the same project name, environment file and server overlays as the running stack. The overlay pins the qualified digest. Clear any `SALTATION_OCI_GENERATOR_IMAGE` override from the shell and environment file for a fresh run. The example uses the regular OCI server profile. On Stage 10, add `-f infra/compose/platform.yml --profile platform` to `stack_compose` and add `--platform` to both budget audits.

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

Record the exit code and evidence before removing the exited driver with `docker rm "$project-generator"`. For a Rust resume (`run-backfill` or `generator-mydata`), export `SALTATION_OCI_GENERATOR_IMAGE` with that run's original `repository@sha256:…` reference, keep the original run arguments and append `--resume`. For an abrupt exit, inspect the recorded driver container and confirm it has exited, then confirm the runtime audit shows no active driver. Read the Bank lease in `truth.stage6_leases` with `_id: "bank"` and verify that its run ID matches the original run. If the lease still belongs to the exited driver, append `--recover-exited-owner` with its recorded owner token.

For a Python resume, keep the same `stack_compose` paths and profiles, verify that they select the original Python image, and use the original run arguments with `--resume`. Use the preceding budget audit procedure around this named launch.

```bash
"${stack_compose[@]}" run -d --pull never --no-deps --name "$project-generator" generator \
  run-backfill --run-id "${RUN_ID:?}" --first "${FIRST_DATE:?}" \
  --days "${BACKFILL_DAYS:?}" --normal --resume
```

To roll back future runs, use the Python launch command with a fresh synthetic fixture, a new run ID and fresh-run arguments.

## Stage 10 v2 OCI lakehouse

The bank publishes canonical `saltation.log/1` JSON to `saltation/bank_events` with zero Bronze wrapping. The shared sink under `infra/iggy-connect/` projects those bytes into `bronze.raw_bank_events`, stringifies `payload`, and preserves the incoming UTF-8 JSON verbatim in `raw_json`. Stage 9 Phase 1 Dual-Sink delivery to MongoDB `bank_logs.events` and Iggy continues.

Stage 9 broker-only operators can still run `platform up -d iggy` with `IGGY_PASSWORD` as the only platform credential. For Stage 10, an empty RustFS key stops RustFS and Iggy Connect at startup. An empty catalog database password stops PostgreSQL even with an existing volume, and Lakekeeper requires both the database password and the encryption key to run `migrate` or `serve`.

1. From the repository root, stop the generator or loadtest and keep both idle through cutover. In the private `infra/compose/.env`, set `RUSTFS_ACCESS_KEY`, `RUSTFS_SECRET_KEY`, `CATALOG_PG_PASSWORD`, and `LAKEKEEPER_PG_ENCRYPTION_KEY`. Keep the encryption key stable across restarts. Keep `IGGY_HTTP_URL=http://iggy:3000` for an active Stage 9 deployment. For a fresh deployment set it after starting Iggy, then recreate the bank to pick up the setting. Clear any conflicting shell overrides.

   Apply the reduced core quotas before starting any lakehouse service. On a retry with lakehouse services already running, stop them using the rollback command below before applying quotas.

   ```sh
   platform() {
     docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env --profile local --profile platform "$@"
   }
   python3 scripts/ops/check_compose_budget.py static
   platform up -d --no-deps --wait oracle mongo bank web alloy loki prometheus grafana
   python3 scripts/ops/check_compose_budget.py runtime --effective --external-connector saltation-edge
   ```

   Use the actual external connector inventory. Confirm the eight core quotas sum to 2.45 vCPU and that the current audit leaves room for the quotas of the platform services still to be started, including the migration. The static matrix reserves 0.15 vCPU for the edge connector and allows 3.50 vCPU steady, 3.90 with one driver, and 4.00 with a driver and the migration overlapping. The worst-case memory limit is 16,106,127,360 bytes against the 16,500,000,000-byte platform ceiling.

2. Start Iggy at its overlay quota, then start storage and the catalog. Check that `catalog-pg` is healthy and that `lakekeeper-migrate` exited with code 0. RustFS and Lakekeeper publish to host loopback only. PostgreSQL is reachable only on the internal `catalog_db` network. Keep the lakehouse endpoints off reverse proxies and tunnels.

   ```sh
   platform up -d iggy
   platform up -d rustfs catalog-pg lakekeeper
   platform ps -a
   ```

   For a fresh deployment, set `IGGY_HTTP_URL=http://iggy:3000` and run `platform up -d --no-deps --wait bank`. Send a smoke event to establish the topic before starting the sink. Existing Stage 9 records already use the canonical envelope and are eligible for Bronze ingestion. Preserve any existing `saltation-bronze` consumer-group checkpoints. Record the cutover window and reconcile retained events against Bronze after startup.

   If this deployment retained data from the original Stage 10 revision, keep the sink stopped and inspect the Bronze schema and Iggy backlog before cutover. Bootstrap rejects the old nullable `channel` column. Preserve the existing table and snapshots. Verify that existing rows have a channel before migrating the column to required with an Iceberg client. If any channels are missing, recover them from canonical events before migrating. If the sink would encounter old wrapped messages, first capture the backlog through the last wrapped offset on each affected partition. Advance only those checkpoints to the captured boundary and reconcile all skipped IDs using canonical replay.

3. Load the RustFS credentials into the bootstrap process environment from the operator's private secret source. Run bootstrap on the OCI host. The bucket request uses the loopback S3 endpoint, and the warehouse uses the Compose-network endpoint that Lakekeeper and the sink can resolve.

   ```sh
   python3 scripts/ops/bootstrap_lakehouse.py \
     --s3-endpoint http://127.0.0.1:9000 --warehouse-s3-endpoint http://rustfs:9000 \
     --lakekeeper-url http://127.0.0.1:8181 &&
     platform up -d --build --no-deps iggy-connect &&
     platform logs --tail 100 iggy-connect
   ```

   Use the [fresh OCI generator launch](#fresh-synthetic-generator-runs-on-oci-arm64) for new generator runs. For load tests, run `python3 scripts/ops/check_compose_budget.py runtime --effective --platform --plan-driver loadtest --external-connector saltation-edge` with the actual connector inventory, then use `platform --profile tools run --rm --no-deps loadtest ...`.

4. Run `python3 scripts/ops/retention.py --check-only` from the repository root. The N-9 **70 GB cap** and **56 GB alert** cover all `saltation_` volumes, including `saltation_iggydata`, `saltation_rustfsdata`, `saltation_rustfslogs`, and `saltation_catalogpgdata`.

5. Confirm the smoke event in Bronze by `event_id`. Reconcile the cutover window and repeat daily. Compare MongoDB `_id` values with distinct Bronze `event_id` values for the same settled `recorded_at` window. Iggy Connect can commit offsets on poll before Iceberg writes succeed. Keep the 18-month MongoDB log retention for recovery.

### Canonical replay

1. Resolve sink errors and identify the event IDs still missing from Bronze. Poll retained Iggy messages with a separate consumer identity, leaving `saltation-bronze` checkpoints intact during the poll. For each missing ID with a canonical Iggy message, reuse its original base64 payload verbatim so the sink receives exactly the original JSON bytes. For a message wrapped by the original Stage 10 revision, validate the canonical envelope inside `raw_json`, then base64-encode the UTF-8 text from that field. Collect retained messages before topic expiry or size-based eviction.
2. For IDs unavailable in Iggy, export the full matching documents from `bank_logs.events` with an `_id` filter and no field projection. Use relaxed JSON Lines from `mongoexport`. Verify that `_id` equals `event_id` and `schema` equals `saltation.log/1`, remove `_id`, then serialize the remaining envelope as UTF-8 JSON and base64-encode it. MongoDB replay reconstructs JSON from the stored document. Its bytes can differ from the original event text. Preserve the payload value and all envelope fields in the reconstructed message.
3. Append small batches to the existing topic through the authenticated broker API. In a private operator directory, create `replay-body.json` with `partitioning` set to `{"kind":"balanced","value":""}` and a `messages` array of `{"id":0,"payload":"BASE64_EVENT_BYTES"}` objects. Use the broker's operator endpoint, normally `http://127.0.0.1:3001`, and an `IGGY_TOKEN` obtained from the authenticated broker login.

   ```sh
   printf 'header = "Authorization: Bearer %s"\n' "${IGGY_TOKEN}" |
     curl -K - -fsS -X POST "${IGGY_HTTP_URL}/streams/saltation/topics/bank_events/messages" \
       -H 'Content-Type: application/json' --data-binary @replay-body.json
   ```

4. Requery Bronze by the replayed IDs and compare the payload and `raw_json` with the replay source. Bronze is append-only. Before retrying a batch, reconcile again and send only IDs still missing.

### Rollback

With the same overlay loaded, stop only the Stage 10 services and keep their named volumes and the reduced quotas. Keep Stage 9 `iggy` running and preserve the bank's dual-sink configuration so canonical events continue to reach Iggy and MongoDB.

```sh
platform stop iggy-connect lakekeeper lakekeeper-migrate catalog-pg rustfs
```

## Stage 11 OCI on-demand pipelines and ML

Use the `platform` helper from Stage 10, which supplies both Compose files, the private environment file, and the `platform` profile. Ensure the Stage 10 lakehouse is running and Bronze has data. Both jobs reuse the RustFS keys in the private environment file. Build the local images before the run window with `platform --profile pipelines build pipelines` and `platform --profile ml build ml`.

Under N-7, run one of `generator`, `loadtest`, `pipelines`, and `ml` at a time. Use the shared operator session to serialize each runtime preflight and launch through job exit. The preflight reads the current Docker state, so keep other operators from launching jobs or changing the stack during that interval. Use `--no-deps` to launch only the batch container against the audited services. Use the actual connector inventory in both commands.

```sh
python3 scripts/ops/check_compose_budget.py runtime --effective --platform --plan-driver pipelines --external-connector saltation-edge &&
  platform --profile pipelines run --rm --no-deps pipelines
```

After the pipeline completes, set `AI_READY_SNAPSHOT_ID` to the reported `ai_ready_snapshot_id` and `MODEL_VERSION` to the version to archive.

```sh
python3 scripts/ops/check_compose_budget.py runtime --effective --platform --plan-driver ml --external-connector saltation-edge &&
  platform --profile ml run --rm --no-deps ml --snapshot-id "${AI_READY_SNAPSHOT_ID:?}" --model-version "${MODEL_VERSION:?}"
```

Each batch phase totals 3.90 vCPU and 16,106,127,360 bytes with the reserved connector. If the catalog migration overlaps, the static total reaches 4.00 vCPU and 16,374,562,816 bytes within the 16,500,000,000-byte platform ceiling.
