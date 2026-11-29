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
| Bank public listener | http://localhost:8080 (`/healthz`) |
| Grafana (admin, `GRAFANA_ADMIN_PASSWORD`) | http://localhost:3000, dashboard "Saltation bank" |

The generator listener (8081), Oracle, MongoDB, Loki and Prometheus are not published.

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
| `python` | `scripts/dev/ci-py.sh lint\|test` | Docker |
| `oracle` | `scripts/dev/it-oracle.sh all`, Compose config check | Docker and the `saltation/oracle-ee:19.19` image |

`scripts/dev/it-oracle.sh` runs Oracle and MongoDB in a separate Compose project (`saltation-it`). Its credentials and lock live in `$SALTATION_IT_DIR` (default `~/.cache/saltation-it`), outside the checkout, so the test database is created once and reused: a typical run skips database creation. The volumes are recreated when the env file is new, when `--fresh` is given, or when the setup key changes (a hash of `infra/oracle/setup/*`, `infra/mongo/init/*`, `infra/oracle/build.sh` and the Oracle image ID), or when the database volumes are not the ones this state created (for example volumes recreated by an older version of the script). Each run resets the schema and `bank_logs.events`, stops application containers before the database targets, and holds a per-host lock. To recover by hand, run `scripts/dev/it-oracle.sh all --fresh` or delete the state directory. It accepts a single target: `mongo-users`, `migrations`, `backfill`, `listeners`, `auth`, `accounts`, `transfers`, `payees`, `outcomes`, `inbound`, `password_reset`, `deposits`, `loans`, `outbox`, `outbox-outage` (stops MongoDB for 120 s during load; about 5 minutes), `observability`, `e2e` or `all`. `--fresh` recreates its volumes.

`all` runs, in order: `mongo-users`; `migrations` (a reset schema, so the bank is in backfill mode); the ordinary suites; `backfill` (resets the schema again, crosses business dates with the day rollover and ends in live mode); the ordinary suites again, now in live mode; `observability`. A single target such as `scripts/dev/it-oracle.sh loans` runs one suite. `e2e` is run on demand and is not part of `all`. It seeds ATM terminals and runs `atm-smoke` after normal activity: wrong PIN, session start, withdrawal, deposit, balance and session replacement. The checks prove Oracle cash postings and session state, relay delivery with terminal coordinates on ATM events, and no PIN or token fields in the bank’s daily `app.YYYY-MM-DD.log` files (mounted read-only).

### Request outcomes

Every request to the bank's API on either listener leaves exactly one `request.completed` event, with the route template, method, HTTP status, response codes and duration. A handler that commits a state change writes it in that transaction; the request middleware writes it for every other response (reads, rejections before the handler, unknown paths, replays). `/healthz`, `/metrics`, `/internal/**` and browser preflights are not recorded.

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

`.github/workflows/repository.yml` runs one job per check group: `rust`, `web` and `python` on GitHub-hosted runners, and `oracle` on the self-hosted `saltation-oracle` runner. Each job runs `python3 scripts/repo.py verify --full --group <group>`, and `summary` requires all of them. Changes to the workflow file are pushed by the owner (`docs/host-setup.md`, "Workflow changes").

`.github/workflows/weekly-fresh.yml` runs `scripts/dev/it-oracle.sh all --fresh` on the same runner, against `main`, every Sunday at 04:00 KST (Saturday 19:00 UTC). It proves that database creation and the whole suite still work from empty volumes, which the reused test database of ordinary runs would hide. The owner can start it by hand with `gh workflow run weekly-fresh.yml`; results are the workflow's runs in the Actions tab, and GitHub emails a failed run to the owner. It is not part of `summary`, so it never blocks a pull request. It shares the runner's test database and lock with the `oracle` job of pull requests: one waits for the other, and the next `oracle` job reuses the database the weekly run leaves behind. GitHub disables scheduled workflows after 60 days without repository activity; the owner re-enables it in the Actions tab.

## OCI ARM resource budget

The shared Ampere A1 host has 4 vCPU and 24 GB RAM. Saltation's N-7 CPU ceiling includes the active server, observability services, any Saltation connector and the single active one-off driver. On A1 one OCI OCPU represents one vCPU. On OCI x86 Compute one OCPU represents two vCPUs. In both cases, Docker CPU quotas are expressed in guest logical CPU equivalents. [Oracle Compute Shapes](https://docs.oracle.com/en-us/iaas/Content/Compute/References/computeshapes.htm)

Before changing the shared deployment, render the checked-in phase budgets:

```sh
python3 scripts/ops/check_compose_budget.py static
```

The matrix reserves 0.15 vCPU and 128 MiB for a connector. Audit the actual Docker context before any one-off launch and again while it runs. Use the connector inventory for the project. The runtime audit requires the full server inventory. Use `--plan-driver loadtest` or `--plan-driver generator` before the launch to include the proposed quota and reject an existing one-off. Pass `--effective` on the Linux Docker host to read the applied cgroup v2 quota, memory limit, and CPU set.

```sh
python3 scripts/ops/check_compose_budget.py runtime --external-connector saltation-edge
```

Replace `saltation-edge` with the actual container name or ID. Repeat the option for multiple external connectors, or use `--no-external-connectors` when there are none. Keep generator and load phases mutually exclusive and serialize their launches through the shared operator session. Use `docker compose --profile tools run --rm SERVICE ...` for a single tool. With a containerized load driver, create `.evidence/loadtest` with private permissions and ownership matching the container user (UID and GID 10001), or use Compose `run --user "$(id -u):$(id -g)"` with a private operator-owned directory. A passing quota snapshot does not establish N-8 health. Record lifecycle, restart and health evidence for the run separately.

## Stage 10 OCI Lakehouse and Bronze sink

The Stage 10 bank's Iggy publisher already sends Bronze-compatible records. It stringifies `payload` and copies the original `saltation.log/1` JSON verbatim into `raw_json`. MongoDB continues to store the full envelope with its original payload type.

Use `saltation-lake` as a regular S3 bucket and Lakekeeper as the Iceberg catalog. RustFS 1.0.7 always registers `/iceberg/v1` and `/_iceberg/v1` on the S3 listener. The deployment disables console access and catalog credential vending with `RUSTFS_CONSOLE_ENABLE=false` and `RUSTFS_TABLE_CATALOG_CREDENTIAL_VENDING=disabled`. Keep RustFS on the private `lakehouse` network with loopback-only host publishing. Keep any `RUSTFS_API_PUBLISH` and `LAKEKEEPER_PUBLISH` overrides on loopback, and keep both services off edge networks, reverse proxies, and tunnels. [RustFS 1.0.7 admin registration](https://github.com/rustfs/rustfs/blob/1.0.7/rustfs/src/admin/mod.rs) · [Credential vending settings](https://github.com/rustfs/rustfs/blob/1.0.7/scripts/table-catalog/README.md)

1. Work from the repository root in the shared operator session. Stop any active generator or loadtest and keep both stopped through cutover. Define the platform command below and, if upgrading an active Stage 9 broker or retrying Stage 10, stop the running platform services while retaining their named volumes. In `infra/compose/.env`, fill in the RustFS and catalog credentials, use a URL-safe `CATALOG_PG_PASSWORD`, and keep `LAKEKEEPER_PG_ENCRYPTION_KEY` stable across restarts. Clear any `COMPOSE_PROFILES` setting in the shell or env file so the first `up` activates only the `local` profile. The empty Iggy URL keeps the bank writing to MongoDB during the transition.

   ```sh
   platform() {
     docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env --profile local --profile platform "$@"
   }
   IGGY_HTTP_URL= docker compose -f infra/compose/compose.yml -f infra/compose/platform.yml --env-file infra/compose/.env --profile local up -d &&
     python3 scripts/ops/check_compose_budget.py runtime --effective --external-connector saltation-edge
   ```

   Substitute the actual external connector inventory. Proceed only after the runtime audit shows all eight core services at the overlay limits (2.45 vCPU total), no active platform services or drivers, and at most 3.00 vCPU including external connectors. This leaves 1.00 vCPU for the platform and catalog migration under the 4.00 vCPU ceiling.

2. Start Iggy and the Lakehouse services.

   ```sh
   platform up -d iggy rustfs catalog-pg lakekeeper
   platform ps -a
   ```

   Confirm `catalog-pg` is healthy, `lakekeeper-migrate` exited with code 0, and RustFS and Lakekeeper answer on their loopback endpoints. For an existing `saltation/bank_events` topic, follow the [Bronze cutover and replay procedure](#bronze-cutover-and-replay) to initialize `saltation-bronze` before enabling Iggy publishing on the Stage 10 bank. For a fresh topic, let the Stage 10 bank create it on first publish and leave the group's offsets unset. Set `IGGY_HTTP_URL=http://iggy:3000` and `IGGY_MESSAGE_EXPIRY_SECS=604800` in the private `.env`, clear any shell override of the URL, then run `platform up -d --build --wait bank`. Send a smoke event and confirm the topic exists before starting the sink.

3. Run the bootstrap on the OCI host using the loopback S3 endpoint for bucket setup and the Compose-network S3 endpoint for the Lakekeeper warehouse. Lakekeeper and the sink resolve `rustfs` to the RustFS container on the Compose network. Load the matching RustFS credentials into the bootstrap process environment from the operator's private secret source.

   ```sh
   python3 scripts/ops/bootstrap_lakehouse.py \
     --s3-endpoint http://127.0.0.1:9000 --warehouse-s3-endpoint http://rustfs:9000 \
     --lakekeeper-url http://127.0.0.1:8181 &&
     platform up -d --build --no-deps iggy-connect &&
     platform logs --tail 100 iggy-connect
   ```

   Before launching either driver, run the runtime budget audit with `--platform --plan-driver SERVICE` and the actual connector inventory. Launch it with `platform --profile tools run --rm SERVICE ...`.

4. Run `python3 scripts/ops/retention.py --check-only` from the repository root. The N-9 **70 GB cap** and **56 GB alert** cover all `saltation_` volumes, including `saltation_iggydata`, `saltation_rustfsdata`, `saltation_rustfslogs` and `saltation_catalogpgdata`.

5. Confirm the smoke event in `bronze.raw_bank_events` by `event_id`. Keep Phase 1 Dual-Sink active with 18 months of MongoDB `bank_logs` retention. Reconcile the cutover window and repeat daily. Compare MongoDB `_id` values with distinct Bronze `event_id` values for the same settled `recorded_at` window, since Iggy Connect can commit on poll before Iceberg writes succeed.

6. For rollback, stop the driver and run `platform stop iggy-connect lakekeeper lakekeeper-migrate catalog-pg rustfs iggy`. Run `IGGY_HTTP_URL= docker compose -f infra/compose/compose.yml --env-file infra/compose/.env --profile local up -d --wait` to restore core CPU limits and MongoDB-only delivery. Keep the named volumes for recovery and clear the Iggy URL in the deployment environment before subsequent core launches.

### Bronze cutover and replay

1. Keep the connector stopped and quiesce Stage 9 Iggy publishing while MongoDB delivery continues. On each partition of `saltation/bank_events`, record the last Stage 9 message offset and collect retained Stage 9 `event_id` values with a read-only poll under a separate consumer identity. Do this before seven-day expiry or earlier size-based eviction. Use the MongoDB `recorded_at` window to recover IDs from evicted messages and from the MongoDB-only interval.
2. For the first start on a retained Stage 9 topic, create the `saltation-bronze` consumer group if needed. Store each nonempty partition's last Stage 9 offset as that group's checkpoint using Iggy's consumer-group offset API, then read back each checkpoint before resuming Iggy publishing with the Stage 10 bank. Leave empty partitions and fresh topics without checkpoints. The pinned connector polls with `Next`, so it resumes after each stored offset. Keep the same group and its checkpoints on ordinary restarts. If Stage 10 messages already follow the legacy messages, use the verified legacy boundary for each partition and preserve any checkpoints already past it. [Pinned Iggy sink runtime](https://github.com/apache/iggy/blob/server-0.9.0/core/connectors/runtime/src/sink.rs)
3. After the Bronze sink starts, repair any sink errors and identify which retained or MongoDB-only cutover IDs are still absent from Bronze. Export those IDs from `bank_logs.events` using an `_id: { "$in": [...] }` filter and no field projection. Use relaxed JSON Lines from `mongoexport` and split the export into small batches. The MongoDB document holds the full envelope plus its storage key `_id`. Remove only `_id` and keep the original `event_id`, timestamps, and all other envelope fields. Serialize the resulting envelope to `raw_json`. For a replay, this is the full envelope reconstructed from MongoDB, where the original JSON text is no longer stored.
4. In a private operator directory, prepare and send each batch. Set `IGGY_HTTP_URL` to the broker's operator endpoint (by default `http://127.0.0.1:3001` on OCI) and load `IGGY_TOKEN` from `access_token.token` returned by the authenticated broker's `POST /users/login`. The encoder mirrors the bank publisher. It copies string envelope columns, keeps a string payload as-is, serializes other non-null payloads to JSON strings, and uses `{}` for an absent or null payload.

   ```sh
   umask 077
   python3 - missing-events.jsonl > replay-body.json <<'PY'
   import base64
   import json
   import sys

   columns = ("schema", "event_id", "event_type", "occurred_at", "recorded_at",
              "request_id", "session_id", "channel")
   messages = []
   with open(sys.argv[1], encoding="utf-8") as source:
       for line in source:
           event = json.loads(line)
           if event.pop("_id") != event["event_id"] or event["schema"] != "saltation.log/1":
               raise ValueError("Invalid Saltation event envelope")
           raw_json = json.dumps(event, ensure_ascii=False, separators=(",", ":"))
           bronze = {name: event[name] for name in columns if isinstance(event.get(name), str)}
           payload = event.get("payload")
           if isinstance(payload, str):
               bronze["payload"] = payload
           else:
               bronze["payload"] = json.dumps({} if payload is None else payload,
                                               ensure_ascii=False, separators=(",", ":"))
           bronze["raw_json"] = raw_json
           encoded = base64.b64encode(json.dumps(bronze, ensure_ascii=False).encode("utf-8"))
           messages.append({"id": 0, "payload": encoded.decode("ascii")})
   json.dump({"partitioning": {"kind": "balanced", "value": ""}, "messages": messages}, sys.stdout)
   PY
   ```

   Once encoding succeeds, append the batch as new messages to the existing topic.

   ```sh
   curl -fsS -X POST "${IGGY_HTTP_URL}/streams/saltation/topics/bank_events/messages" \
     -H "Authorization: Bearer ${IGGY_TOKEN}" -H "Content-Type: application/json" \
     --data-binary @replay-body.json
   ```

5. Requery Bronze by the replayed IDs and compare the payload and complete `raw_json` envelope with MongoDB. Before retrying a batch, reconcile again and send only IDs still missing. Bronze is append-only, so verify by distinct `event_id` and retain the MongoDB copies for further recovery.
