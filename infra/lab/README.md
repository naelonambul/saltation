# Saltation VMware Lab (`x86_64` Native, Docker-Free)

Multi-VM `x86_64` deployment of Saltation on a Windows host running VMware Workstation Pro using [`win-vmware-lab`](https://github.com/naelonambul/win-vmware-lab) (Windows PowerShell 5.1 + Terraform `elsudano/vmworkstation` via `vmrest` + dedicated Linux Ansible controller VM `lab-controller` on Bridged LAN `VMnet0`), running every component natively without Docker.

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

1. A Windows `x86_64` host prepared with [`win-vmware-lab`](https://github.com/naelonambul/win-vmware-lab):
   - Preflight passes: `.\lab.cmd network`, `.\windows\setup.cmd Status -Json`, and `.\lab.cmd status` (exit `0`).
   - Base VMs prepared for both `ubuntu-24.04` and `oraclelinux-8`, plus `lab-controller` running (`.\lab.cmd setup --image ubuntu-24.04` and `.\lab.cmd setup --image oraclelinux-8`).
2. The owner-downloaded Oracle Database 19c EE x86-64 RPM (`oracle-database-ee-19c-1.0-1.x86_64.rpm`) obtained under the Oracle Technology Network (OTN) developer license. Never commit this file.
3. A local, untracked secrets file inside **`lab-controller`** (`~/.config/saltation-lab/secrets.yml`, `chmod 600`), matching the keys in [secrets.yml.example](secrets.yml.example). Because `.\lab.cmd configure` runs `ansible-playbook` inside `lab-controller` as user `lab`, `lookup('env', 'HOME')/.config/saltation-lab/secrets.yml` resolves on `lab-controller`. Set `sim_token` and `internal_token` to distinct quoted random hex strings. The bank and generator smoke test use these credentials on port 8080. Set `core_rpc_token` and `core_product_signing_key` to distinct quoted random hex strings in that file. Both bank units use `core_rpc_token` as `SALTATION_CORE_RPC_TOKEN` to authenticate loopback RPC calls and `core_product_signing_key` as `SALTATION_CORE_PRODUCT_SIGNING_KEY` to sign and verify product movements; in split-role mode, both `saltation-bank-core.service` (`/core/v1/healthz` with `X-Core-Token`) and `saltation-bank.service` (`/readyz`) fail closed with `503` if `SALTATION_CORE_PRODUCT_SIGNING_KEY` is missing or blank.

> **Template note:** `win-vmware-lab` uses JSON (`vms.tfvars.example.json`). The older HCL `vms.tfvars.example` is retained for reference only.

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

> **Note on `saltation-oracle` disk space:** `vms.tfvars.example.json` allocates `45 GB` (`disk_gb: 45`) to `saltation-oracle` for Oracle 19c EE + smoke and backfill headroom.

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

`wire-and-smoke.yml` discovers each VM's Bridged LAN IP from Ansible facts (falling back to `ansible_host`, overridable via `-e oracle_lan_ip=... -e mongo_lan_ip=... -e bank_lan_ip=... -e web_lan_ip=...`). On `saltation-bank`, both units run `/usr/local/bin/bank`:

- `saltation-bank-core.service` runs first with `SALTATION_ROLE=core`. It applies Oracle migrations, handles rollover, runs the single MongoDB outbox relay, serves metrics on `127.0.0.1:9101`, and writes logs to `/var/log/saltation-core`. The playbook checks `http://127.0.0.1:8082/core/v1/healthz` with the `X-Core-Token` header (which returns `503` if `SALTATION_CORE_PRODUCT_SIGNING_KEY` is missing or blank).
- `saltation-bank.service` depends on the core unit and runs with `SALTATION_ROLE=service`. It calls Core RPC over loopback, uses `SALTATION_CORS_ORIGINS` for `saltation-web`, serves metrics on `:9100`, and writes logs to `/var/log/saltation`. (In Docker Compose deployments, Alloy and Prometheus similarly separate Service and Core telemetry under `job="bank"` and `job="bank-core"`.)

Before the smoke test, the playbook checks service readiness at `:8080/readyz`, both metrics endpoints at `:9100/metrics` and `:9101/metrics` on the bank VM, and web health at `saltation-web:8088/healthz`. It also verifies that `saltation-gen` cannot reach Core RPC (`:8082`) or Core metrics (`:9101`) on the bank VM's LAN IP. The smoke test seeds 20 customers and 5 counterparties from `saltation-gen`, switches the simulated clock to `live`, drives transfers, and verifies delivered `bank_logs.events` and `truth.labels` counts on `saltation-mongo`.

To roll an upgraded `saltation-bank` VM back to single-service `SALTATION_ROLE=all`, stop and disable `saltation-bank-core.service`, remove `/etc/systemd/system/saltation-bank-core.service` and `/etc/saltation-bank-core.env`, and run `systemctl daemon-reload` before reapplying the previous playbook so two outbox relays cannot run together.

## Optional Stage 9 Streaming and Stage 10 v2 Lakehouse Tiers

`bank` publishes canonical `saltation.log/1` JSON to Iggy at `saltation/bank_events` and continues writing to MongoDB `bank_logs.events` in Phase 1 Dual-Sink mode. Native x86-64 VMs and OCI ARM64 containers use the same [Iceberg sink patch](../iggy-connect/patches/iceberg-sink-raw-bronze.patch), [connectors config](../iggy-connect/config.toml), and [sink config](../iggy-connect/sinks/iceberg.toml). The patched sink consumes raw messages, stringifies `payload`, and preserves the incoming UTF-8 JSON byte for byte in `raw_json`. It appends to `bronze.raw_bank_events` through the Lakekeeper Iceberg REST catalog, with Parquet data in the RustFS bucket `saltation-lake`.

Add one or more Ubuntu 24.04 x86-64 VMs to the `iggy` inventory group in `vms.tfvars.json`. For Stage 10 v2, add one Ubuntu 24.04 x86-64 VM to the `lake` group. The Lakehouse playbook uses that guest's `ansible_host` for service traffic. If the guest has a separate service address, pass `-e "lake_lan_ip=<lake-lan-ip>"` when running `lakehouse.yml`.

Set these keys as single-line YAML strings in the private `~/.config/saltation-lab/secrets.yml` on `lab-controller`.

- `iggy_root_password` authenticates the bank and connector to Iggy. The default username is `iggy`. If you set `iggy_root_username` in the secrets file, set the bank's `IGGY_USERNAME` to match.
- `rustfs_access_key` and `rustfs_secret_key` authenticate RustFS clients, including bootstrap and the sink. Update the Lakekeeper warehouse's stored S3 credential when rotating these keys.
- `lakekeeper_pg_password` authenticates Lakekeeper to its PostgreSQL role. Keep `lakekeeper_pg_encryption_key` stable across redeployments that reuse the catalog database.

PostgreSQL 16 listens on `127.0.0.1:5432` inside the Lakehouse VM. Before starting RustFS and Lakekeeper, the playbook activates and verifies a persistent nftables allowlist on the `lake` host. It permits SSH on TCP `22` and limits TCP `9000` (RustFS), `8181` (Lakekeeper), and `9102` (metrics) to loopback and the `iggy` hosts' `ansible_host` IPs. An unlisted `lab-controller` keeps SSH access without gaining access to those three service ports; pass `lakehouse_allowed_cidrs` only for additional trusted addresses or CIDRs that explicitly need access. Set `lakehouse_allowed_sources` to the Iggy VMs' service-traffic IPs if those differ from their inventory IPs. The RustFS console, table-catalog credential vending, and scanner are disabled. Lakekeeper handles Iceberg catalog operations, and the connectors HTTP API is disabled. [RustFS 1.0.7](https://github.com/rustfs/rustfs/releases/tag/1.0.7) · [Lakekeeper v0.15.1](https://github.com/lakekeeper/lakekeeper/releases/tag/v0.15.1)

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

The playbook defaults to the Lakehouse VM's `ansible_host`. If you set `lake_lan_ip` during Stage 10 deployment, pass the same override to `sail.yml`. The playbook reads the RustFS keys from the private lab secrets file and writes root-only job environments. Each wrapper starts its own systemd scope with a `2G` memory cap by default. Set `sail_memory_max` at deployment to override that cap.

On the Sail VM, run `sudo saltation-pipelines` after Bronze has data. Run `saltation-pipelines` as a single serialized writer against the `lake` host. Set `AI_READY_SNAPSHOT_ID` to its emitted `ai_ready_snapshot_id` and `MODEL_VERSION` to the version to archive, then launch ML.

```bash
sudo saltation-ml --snapshot-id "${AI_READY_SNAPSHOT_ID:?}" --model-version "${MODEL_VERSION:?}"
```

## Step 5: Graceful Shutdown and Cleanup

Stop application/driver VMs before stateful database VMs. Never use `--hard` on database nodes without explicit confirmation, and always preview `destroy` with `--dry-run`:

With the optional tiers running, shut down the Iggy VMs after stopping the bank and then shut down the Lakehouse VM. For a Stage 10 v2 rollback with Phase 1 Dual-Sink still running, stop `iggy-connectors.service` on the Iggy VMs before stopping the Lakehouse services. Preserve the Iggy consumer-group state and Lakehouse data directories for the next deployment.

```powershell
.\lab.cmd down saltation-gen saltation-web saltation-bank
.\lab.cmd down saltation-mongo saltation-oracle
# To remove workload VMs later (preserves bases and lab-controller):
# .\lab.cmd destroy --confirm=saltation-bank,saltation-gen,saltation-mongo,saltation-oracle,saltation-web --dry-run
```

## Native x86 CPU and Stack Calibration

Start from the Windows `win-vmware-lab` host directory. Run `.\lab.cmd network`, `.\windows\setup.cmd Status -Json`, and `.\lab.cmd status` to inspect power, bridge state, and `vmrest`. Terraform manages VMware Workstation through loopback `vmrest`, and `lab-controller` connects to each guest with pinned Ed25519 host keys. Keep unrelated VMs powered off during calibration runs.

Record guest vCPU and memory from `vms.tfvars.json`/`vmrest`, guest `cpu.max` and `cpu.stat` for workload cgroups, service health, and the Git revision or binary digest. Measure Windows available memory and paging before and during the run, accounting for each powered VMware guest and `lab-controller`.

Use the transfer harness in [loadtest](../../loadtest) and matched synthetic workloads when calibrating x86 allocations or comparing downstream Rust-native (`Iggy`, `RustFS`, `Lakekeeper`, `Sail`) vs. classic (`Kafka`, `Hadoop/HDFS`, `Spark`) CPU and memory usage. Establish a baseline with secret-free environment metadata, then vary one CPU or memory allocation at a time. Keep VM and driver placement fixed, repeat each candidate under the same offered load, reject under-delivery, and compare application errors, N-5 ledger correctness evidence, and host/guest health. Keep raw captures in ignored `.evidence/`, exclude Oracle Database measured performance figures from tracked files and PRs per `REVIEW.md`, and record OCI acceptance separately.
