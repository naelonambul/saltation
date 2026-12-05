# Saltation VMware Lab (`x86_64` Native, Docker-Free)

Deploy Saltation without Docker on bridged Windows VMware Workstation guests with [win-vmware-lab](https://github.com/naelonambul/win-vmware-lab). The lab uses PowerShell 5.1, Terraform `elsudano/vmworkstation` via `vmrest`, and the Linux Ansible controller `lab-controller`.

## Topology (5 VMs, 14 vCPU / 20 GB RAM)

| VM | Image (`x86_64`) | vCPU / RAM / Disk | Ansible Groups | Services |
|---|---|---:|---|---|
| `saltation-oracle` | `oraclelinux-8` | 4 vCPU / 8 GB / 45 GB | `db`, `oracle` | Oracle Database 19c EE (`:1521/ORCLPDB1`), `SALTATION_DATA`, 4 GB-capped `OUTBOX_TS` |
| `saltation-mongo` | `ubuntu-24.04` | 2 vCPU / 4 GB / 30 GB | `db`, `mongo` | MongoDB 8.0 (`:27017`, WiredTiger 1.5 GB, `bank_logs` + `truth` user isolation) |
| `saltation-bank` | `ubuntu-24.04` | 4 vCPU / 4 GB / 30 GB | `app`, `bank` | Rust 1.99.1 `bank` in two systemd units: `saltation-bank.service` (`:8080`, `:9100`) and `saltation-bank-core.service` (RPC `127.0.0.1:8082`, metrics `127.0.0.1:9101`) |
| `saltation-web` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `web` | `nginx` Mobile SPA static server (`:8088`, pointing at `saltation-bank:8080`) |
| `saltation-gen` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `gen`, `generator` | Rust (`saltation-gen`) `/usr/local/bin/saltation-gen` |

Every VM attaches a Bridged NIC on `VMnet0` with a non-overlapping static LAN IP (`ip`, `gateway`, `dns` in `vms.tfvars.json`). The Ansible playbooks automatically fall back to `ansible_host` when no separate `lan0` NIC is present.

> **VMware Bridge Note:** Always run `.\lab.cmd network` before `setup` or `up` and confirm `vmnet0_bridge.resolved` is `true` on the active physical NIC. Never reset VMware networks.

## Prerequisites

1. A Windows x86-64 host with `win-vmware-lab`, prepared `ubuntu-24.04` and `oraclelinux-8` bases (`lab.cmd setup --image <image>`), and a running `lab-controller`. The preflight below must pass.
2. The owner-downloaded Oracle 19c EE RPM (`oracle-database-ee-19c-1.0-1.x86_64.rpm`) under the OTN developer license. Keep it untracked.
3. On `lab-controller`, as the `lab` user, create `~/.config/saltation-lab/secrets.yml` with mode `600` and the keys from [secrets.yml.example](secrets.yml.example). Use distinct quoted random hex strings for `sim_token`, `internal_token`, `core_rpc_token`, and `core_product_signing_key`. The first two authenticate Bank and generator smoke requests on port 8080. The Bank units use the other two for loopback RPC authentication and signing product movements. Keep the signing key stable on redeploy.

Use `vms.tfvars.example.json` for VMware. The HCL example is archival.

## Step 1: Provision and Boot All 5 VMs (`win-vmware-lab`)

From your `win-vmware-lab` checkout in Windows PowerShell 5.1:

```powershell
Copy-Item <path-to-saltation>\infra\lab\vms.tfvars.example.json .\vms.tfvars.json
# Edit .\vms.tfvars.json and replace the RFC 5737 placeholder IPs (192.0.2.x,
# preserving each guest's /24 CIDR prefix), gateway (192.0.2.1), and DNS
# resolver (192.0.2.53) with unused static addresses and settings for your
# Bridged VMnet0 LAN.

.\lab.cmd network
.\windows\setup.cmd Status -Json
.\lab.cmd status

.\lab.cmd up --dry-run
.\lab.cmd up                                                # create clones OFF
.\lab.cmd up saltation-oracle saltation-mongo               # boot DB tier first
.\lab.cmd up saltation-bank saltation-web saltation-gen     # boot app/web/gen tier
.\lab.cmd check --peer <ora-ip>:22,<mongo-ip>:22,<bank-ip>:22,<web-ip>:22,<gen-ip>:22 --wait 180
.\lab.cmd check
```

The example gives Oracle 45 GB for Oracle 19c EE, smoke tests, and backfill.

## Step 2: Deploy MongoDB, Bank (Rust), Web (nginx), and Generator

```powershell
.\lab.cmd configure <path-to-saltation>\infra\lab\ansible\site.yml
```

## Step 3: Transfer Oracle 19c RPM and Install Natively on `saltation-oracle`

Copy the owner-downloaded RPM to `saltation-oracle:/tmp/` using `win-vmware-lab`'s pinned Ed25519 key and `known_hosts` (never disable host key checking), then run `oracle.yml`:

```powershell
# Default private_dir; substitute the `private_dir` path configured in lab.json if customized.
$pdir = "$env:USERPROFILE\.config\win-vmware-lab"
scp -B -i "$pdir\id_ed25519" `
  -o BatchMode=yes -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=none `
  -o IdentitiesOnly=yes -o HostKeyAlgorithms=ssh-ed25519 -o HostKeyAlias=saltation-oracle `
  -o "UserKnownHostsFile=$pdir\known_hosts" `
  <path-to>\oracle-database-ee-19c-1.0-1.x86_64.rpm "lab@<oracle-ip>:/tmp/oracle-database-ee-19c-1.0-1.x86_64.rpm"

.\lab.cmd configure <path-to-saltation>\infra\lab\ansible\oracle.yml
```

## Step 4: Wire `saltation-bank` (`systemd`) and Run 5-VM E2E Smoke Test

```powershell
.\lab.cmd configure <path-to-saltation>\infra\lab\ansible\wire-and-smoke.yml
```

`wire-and-smoke.yml` discovers bridged IPs from facts, falls back to `ansible_host`, and accepts `oracle_lan_ip`, `mongo_lan_ip`, `bank_lan_ip`, and `web_lan_ip` overrides. Both units run `/usr/local/bin/bank`.

- `saltation-bank-core.service` (`SALTATION_ROLE=core`) handles Oracle migrations, rollover, and the sole MongoDB outbox relay. Logs are in `/var/log/saltation-core`; metrics listen on `127.0.0.1:9101`.
- `saltation-bank.service` (`SALTATION_ROLE=service`) depends on Core, calls it via loopback, and sets `SALTATION_CORS_ORIGINS` for the web VM. Logs are in `/var/log/saltation`; metrics listen on `:9100`. Compose telemetry uses jobs `bank` and `bank-core`.

HTTP 503 from Core health or Service readiness on a fresh install can mean `SALTATION_CORE_PRODUCT_SIGNING_KEY` is blank. Check that the protected `core_product_signing_key` is set without printing it. Supply it and rerun the playbook. Verify `127.0.0.1:8082/core/v1/healthz` with `X-Core-Token`, `:8080/readyz`, both metrics endpoints, and `saltation-web:8088/healthz`. The playbook also checks that the generator cannot reach Core RPC or metrics on the Bank LAN address, seeds 20 customers and 5 counterparties, switches the clock to `live`, drives transfers, and verifies MongoDB `bank_logs.events` and `truth.labels` counts.

To roll an upgraded `saltation-bank` VM back to single-service `SALTATION_ROLE=all`, stop and disable `saltation-bank-core.service`, remove `/etc/systemd/system/saltation-bank-core.service` and `/etc/saltation-bank-core.env`, and run `systemctl daemon-reload` before reapplying the previous playbook so two outbox relays cannot run together.

## Optional Stage 9 Streaming and Stage 10 v2 Lakehouse Tiers

`bank` publishes canonical `saltation.log/1` JSON to Iggy at `saltation/bank_events` and continues writing to MongoDB `bank_logs.events` in Phase 1 Dual-Sink mode. Native x86-64 VMs and OCI ARM64 containers use the same [Iceberg sink patch](../iggy-connect/patches/iceberg-sink-raw-bronze.patch), [connectors config](../iggy-connect/config.toml), and [sink config](../iggy-connect/sinks/iceberg.toml). The patched sink consumes raw messages, stringifies `payload`, and preserves the incoming UTF-8 JSON byte for byte in `raw_json`. It appends to `bronze.raw_bank_events` through the Lakekeeper Iceberg REST catalog, with Parquet data in the RustFS bucket `saltation-lake`.

Add one or more Ubuntu 24.04 x86-64 VMs to the `iggy` inventory group in `vms.tfvars.json`. For Stage 10 v2, add one Ubuntu 24.04 x86-64 VM to the `lake` group. The Lakehouse playbook uses that guest's `ansible_host` for service traffic. If the guest has a separate service address, pass `-e "lake_lan_ip=<lake-lan-ip>"` when running `lakehouse.yml`.

Set these keys as single-line YAML strings in the private `~/.config/saltation-lab/secrets.yml` on `lab-controller`.

- `iggy_root_password` authenticates the bank and connector to Iggy. The default username is `iggy`. If you set `iggy_root_username` in the secrets file, set the bank's `IGGY_USERNAME` to match.
- `rustfs_access_key` and `rustfs_secret_key` authenticate RustFS clients, including bootstrap and the sink. Update the Lakekeeper warehouse's stored S3 credential when rotating these keys.
- `lakekeeper_pg_password` authenticates Lakekeeper to its PostgreSQL role. Keep `lakekeeper_pg_encryption_key` stable across redeployments that reuse the catalog database.

PostgreSQL 16 binds to `127.0.0.1:5432`. Before starting RustFS and Lakekeeper, `lakehouse.yml` verifies a persistent nftables allowlist. SSH remains reachable from the LAN, including from controllers excluded from the service allowlist. TCP `9000`, `8181`, and `9102` accept loopback and Iggy inventory addresses. Override service addresses via `lakehouse_allowed_sources` and grant additional hosts via `lakehouse_allowed_cidrs`. After a DHCP lease change, refresh those values and `lake_lan_ip` from the live inventory before reapplying Lakehouse and Sail. RustFS console, catalog credential vending, scanner, and the connectors HTTP API are disabled. [RustFS 1.0.7](https://github.com/rustfs/rustfs/releases/tag/1.0.7) · [Lakekeeper v0.15.1](https://github.com/lakekeeper/lakekeeper/releases/tag/v0.15.1)

If Ansible Core 2.16 rejects a mapping as command `stdin` at **Verify the live Lakehouse allowlist sources**, use `{{ lakehouse_firewall_sources.stdout | from_json | to_json }}` for that task's `stdin` in the staged playbook. Keep the live nftables check and rerun the probes below.

### Deploy

The Windows lab runner transfers the directory containing the playbook to `lab-controller`. From the `win-vmware-lab` checkout, stage the playbooks and their shared inputs together.

```powershell
$saltation = '<path-to-saltation>'
$stage = Join-Path $env:TEMP ('saltation-stage10-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $stage | Out-Null
New-Item -ItemType Directory -Path (Join-Path $stage 'iggy-connect\patches') -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $stage 'iggy-connect\sinks') -Force | Out-Null
foreach ($playbook in 'iggy.yml', 'lakehouse.yml') {
    Copy-Item (Join-Path $saltation "infra\lab\ansible\$playbook") $stage
}
foreach ($asset in 'config.toml', 'sinks\iceberg.toml', 'patches\iceberg-sink-raw-bronze.patch') {
    Copy-Item (Join-Path $saltation "infra\iggy-connect\$asset") (Join-Path $stage "iggy-connect\$asset")
}
Copy-Item (Join-Path $saltation 'scripts\ops\bootstrap_lakehouse.py') $stage
.\lab.cmd configure (Join-Path $stage 'iggy.yml')
```

[`iggy.yml`](ansible/iggy.yml) builds the native Iggy server from `server-0.9.0` if needed, starts it, and checks its local HTTP ping. When the shared patch digest changes or a connector artifact is missing, the playbook restores the source tag, checks and applies the patch, runs the Iceberg sink unit tests, and rebuilds the connectors runtime and plugin.

Enable Phase 1 Dual-Sink on the bank VM with `IGGY_HTTP_URL=http://<iggy-ip>:3000` and `IGGY_PASSWORD` set from the private Iggy password. Generate a bank event on a fresh broker so the bank creates `saltation/bank_events`. The Lakehouse playbook checks that topic before starting the sink. Preserve existing `saltation-bronze` consumer-group checkpoints on redeployment.

For Stage 10 v2, run the Lakehouse playbook next.

```powershell
.\lab.cmd configure (Join-Path $stage 'lakehouse.yml')
```

[`lakehouse.yml`](ansible/lakehouse.yml) starts PostgreSQL and RustFS, migrates and starts Lakekeeper, then runs the shared bootstrap script to create or verify the bucket, warehouse, and Bronze table. On the Iggy VMs it copies the shared TOML files verbatim, sets VM endpoints and credentials through a protected systemd environment file, and starts `iggy-connectors.service` against the local broker at `127.0.0.1:8090`.

### Verify

On an Iggy VM, verify the services and inspect the sink log.

```bash
curl -fsS http://127.0.0.1:3000/ping
systemctl is-active iggy-server.service iggy-connectors.service
sudo journalctl -u iggy-connectors.service -n 50 --no-pager
```

On the Lakehouse VM, verify the PostgreSQL listener with `sudo ss -ltn 'sport = :5432'` and check `systemctl is-active saltation-lake-firewall.service postgresql@16-main.service rustfs.service lakekeeper.service`. Inspect the live allowlist with `sudo nft list table inet saltation_lake`. From an `iggy` VM, set `LAKE_LAN_IP` to the address used by the playbook and check all three ports and the catalog table.

```bash
set -euo pipefail
lake="${LAKE_LAN_IP:?Set LAKE_LAN_IP}"
curl -fsS "http://$lake:9000/health/ready"
curl -fsS "http://$lake:8181/health"
curl -fsS "http://$lake:9102/metrics" >/dev/null
catalog="http://$lake:8181/catalog/v1"
prefix=$(curl -fsS "$catalog/config?warehouse=saltation" | jq -er '(.overrides.prefix // .defaults.prefix // "saltation") | @uri')
curl -fsS "$catalog/$prefix/namespaces/bronze/tables/raw_bank_events" \
  | jq -e '.metadata as $m | $m.schemas[] | select(."schema-id" == $m."current-schema-id")'
```

From an excluded LAN host, set the same `LAKE_LAN_IP` and run the TCP probes below. Each probe should time out while the checks from `iggy` succeed.

```bash
for port in 9000 8181 9102; do
  nc -vz -w 3 "$LAKE_LAN_IP" "$port"
done
```

Generate a smoke event through the bank and query `bronze.raw_bank_events` by `event_id` with an Iceberg reader against the Lakekeeper `/catalog` endpoint and path-style S3 access to RustFS. Compare `raw_json` with the original Iggy message bytes and verify that `payload` contains the same JSON value as the original envelope, serialized as a string. Reconcile settled MongoDB and Bronze event IDs and replay missing events as needed. Use the Iggy VM's local broker HTTP endpoint at `http://127.0.0.1:3000` for the replay commands. [Bronze cutover and canonical replay](../../docs/dev-host.md#canonical-replay)

## Optional Stage 11 Native Sail and ML

Add at least one Ubuntu 24.04 x86-64 VM to the `sail` inventory group and keep one VM in `lake`. Before deploying the batch jobs, rerun the staged Stage 10 Lakehouse playbook with the Sail VM's service-traffic LAN IP as a `/32` in `lakehouse_allowed_cidrs`. Include one entry per Sail VM, retain any existing additional allowlist entries, and carry forward Stage 10 extra vars such as `lake_lan_ip` and `lakehouse_allowed_sources` in the staged JSON.

```powershell
'{"lakehouse_allowed_cidrs":["<sail-lan-ip>/32"]}' |
    Set-Content -Encoding ascii (Join-Path $stage 'stage11-lakehouse-vars.json')
.\lab.cmd configure (Join-Path $stage 'lakehouse.yml') -e '@stage11-lakehouse-vars.json'
```

Stage `sail.yml` alongside both projects in a fresh directory. The lab runner copies this directory to `lab-controller`.

```powershell
$sailStage = Join-Path $env:TEMP ('saltation-stage11-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $sailStage | Out-Null
Copy-Item (Join-Path $saltation 'infra\lab\ansible\sail.yml') $sailStage
foreach ($project in 'pipelines', 'ml') {
    $destination = Join-Path $sailStage $project
    New-Item -ItemType Directory -Path $destination | Out-Null
    foreach ($asset in 'pyproject.toml', 'uv.lock', "saltation_$project") {
        Copy-Item -Recurse -ErrorAction Stop (Join-Path $saltation "$project\$asset") $destination
    }
}
.\lab.cmd configure (Join-Path $sailStage 'sail.yml')
```

Pass the same `lake_lan_ip` override to `sail.yml` if used for Lakehouse. Sail reads the private RustFS keys, writes root-only job environments, and runs each job in its own systemd scope. The default memory cap is `2G` and can be changed with `sail_memory_max`.

After Bronze has data, run `sudo saltation-pipelines` as a single writer. Use its emitted `ai_ready_snapshot_id` for ML.

```bash
sudo saltation-ml --snapshot-id "${AI_READY_SNAPSHOT_ID:?}" --model-version "${MODEL_VERSION:?}"
```

For a downstream-only fixture, seed Bronze directly, check AI Ready rows, and read back the snapshot's ML artifact. If an Iggy alias stands in for the Sail address in the firewall source list, limit the fixture play to `localhost,lake,sail` to avoid running Iggy tasks on Sail. A direct Bronze fixture covers Sail and ML; test the Iggy connector separately.

## Step 5: Graceful Shutdown and Cleanup

Stop application/driver VMs before stateful database VMs. Never use `--hard` on database nodes without explicit confirmation, and always preview `destroy` with `--dry-run`:

With the optional tiers running, shut down the Iggy VMs after stopping the bank and then shut down the Lakehouse VM. For a Stage 10 v2 rollback with Phase 1 Dual-Sink still running, stop `iggy-connectors.service` on the Iggy VMs before stopping the Lakehouse services. Preserve the Iggy consumer-group state and Lakehouse data directories for the next deployment.

```powershell
.\lab.cmd down saltation-gen saltation-web saltation-bank
.\lab.cmd down saltation-mongo saltation-oracle
# To remove workload VMs later (preserves bases and lab-controller):
# .\lab.cmd destroy --confirm=saltation-bank,saltation-gen,saltation-mongo,saltation-oracle,saltation-web --dry-run
```

## Classic deployment and shutdown

Stage `classic-service-facts.yml` and `classic/` with the entry playbook. Keep a reachable Bank guest in inventory for Kafka's source allowlist. Its service can stay stopped for a storage-only check.

Check a replicated Kafka produce/consume round trip, a file with three live HDFS replicas, and stable Kafka and HDFS IDs across reapply. Verify a Spark job on YARN reaches completion with an application ID and registered executors. Hadoop MapReduce remains unverified after an ApplicationMaster startup failure.

Stop writers and compute jobs before Kafka. Check `Result`, `ExecMainStatus`, and the journal on each broker even if VMware reports power off. The rebuild saw two broker exit-code failures and one stop timeout. On restart, check the existing cluster ID, quorum, in-sync replicas, and produce/consume before admitting writers.

## Native x86 CPU and Stack Calibration

From the Windows lab directory, check power, bridge, and `vmrest` as in Step 1. The controller connects to each guest with pinned Ed25519 keys. Keep unrelated guests off.

Record guest vCPU and memory from `vms.tfvars.json`/`vmrest`, guest `cpu.max` and `cpu.stat` for workload cgroups, service health, and the Git revision or binary digest. Measure Windows available memory and paging before and during the run, accounting for each powered VMware guest and `lab-controller`.

Use the transfer harness in [loadtest](../../loadtest) and matched synthetic workloads when calibrating x86 allocations or comparing downstream Rust-native (`Iggy`, `RustFS`, `Lakekeeper`, `Sail`) vs. classic (`Kafka`, `Hadoop/HDFS`, `Spark`) CPU and memory usage. Establish a baseline with secret-free environment metadata, then vary one CPU or memory allocation at a time. Keep VM and driver placement fixed, repeat each candidate under the same offered load, reject under-delivery, and compare application errors, N-5 ledger correctness evidence, and host/guest health. Keep raw captures in ignored `.evidence/`, exclude Oracle Database measured performance figures from tracked files and PRs per `REVIEW.md`, and record OCI acceptance separately.
