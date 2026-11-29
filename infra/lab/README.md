# Saltation VMware Lab (`x86_64` Native, Docker-Free)

Multi-VM `x86_64` deployment of Saltation on a Windows host running VMware Workstation Pro using [`win-vmware-lab`](https://github.com/naelonambul/win-vmware-lab) (Windows PowerShell 5.1 + Terraform `elsudano/vmworkstation` via `vmrest` + dedicated Linux Ansible controller VM `lab-controller` on Bridged LAN `VMnet0`), running every component natively without Docker.

## Topology (5 VMs, 14 vCPU / 20 GB RAM)

| VM | Image (`x86_64`) | vCPU / RAM / Disk | Ansible Groups | Services |
|---|---|---:|---|---|
| `saltation-oracle` | `oraclelinux-8` | 4 vCPU / 8 GB / 45 GB | `db`, `oracle` | Oracle Database 19c EE (`:1521/ORCLPDB1`), `SALTATION_DATA`, 4 GB-capped `OUTBOX_TS` |
| `saltation-mongo` | `ubuntu-24.04` | 2 vCPU / 4 GB / 30 GB | `db`, `mongo` | MongoDB 8.0 (`:27017`, WiredTiger 1.5 GB, `bank_logs` + `truth` user isolation) |
| `saltation-bank` | `ubuntu-24.04` | 4 vCPU / 4 GB / 30 GB | `app`, `bank` | Rust 1.99.1 `bank` (`systemd`: `:8080`, `:8081`, `:9100`) |
| `saltation-web` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `web` | `nginx` Mobile SPA static server (`:8088`, pointing at `saltation-bank:8080`) |
| `saltation-gen` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `gen`, `generator` | Python 3.13 (`uv 0.8.17`) `/opt/venv/bin/saltation-gen` |

Every VM attaches a Bridged NIC on `VMnet0` with a non-overlapping static LAN IP (`ip`, `gateway`, `dns` in `vms.tfvars.json`). The Ansible playbooks automatically fall back to `ansible_host` when no separate `lan0` NIC is present.

> **VMware Bridge Note:** Always run `.\lab.cmd network` before `setup` or `up` and confirm `vmnet0_bridge.resolved` is `true` on the active physical NIC. Never reset VMware networks.

## Prerequisites

1. A Windows `x86_64` host prepared with [`win-vmware-lab`](https://github.com/naelonambul/win-vmware-lab):
   - Preflight passes: `.\lab.cmd network`, `.\windows\setup.cmd Status -Json`, and `.\lab.cmd status` (exit `0`).
   - Base VMs prepared for both `ubuntu-24.04` and `oraclelinux-8`, plus `lab-controller` running (`.\lab.cmd setup --image ubuntu-24.04` and `.\lab.cmd setup --image oraclelinux-8`).
2. The owner-downloaded Oracle Database 19c EE x86-64 RPM (`oracle-database-ee-19c-1.0-1.x86_64.rpm`) obtained under the Oracle Technology Network (OTN) developer license. Never commit this file.
3. A local, untracked secrets file inside **`lab-controller`** (`~/.config/saltation-lab/secrets.yml`, `chmod 600`), matching the keys in [secrets.yml.example](secrets.yml.example). Because `.\lab.cmd configure` runs `ansible-playbook` inside `lab-controller` as user `lab`, `lookup('env', 'HOME')/.config/saltation-lab/secrets.yml` resolves on `lab-controller`.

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

`wire-and-smoke.yml` discovers each VM's Bridged LAN IP from Ansible facts (falling back to `ansible_host`, overridable via `-e oracle_lan_ip=... -e mongo_lan_ip=... -e bank_lan_ip=... -e web_lan_ip=...`), configures `SALTATION_CORS_ORIGINS` for `saltation-web`, starts `saltation-bank.service` (applying all Oracle SQL migrations automatically), verifies `:8080/healthz`, `:9100/metrics`, and `saltation-web:8088/healthz`, seeds 20 customers and 5 counterparties from `saltation-gen`, switches the simulated clock to `live`, drives live transfers, and verifies delivered `bank_logs.events` and `truth.labels` counts on `saltation-mongo`.

## Optional Stage 9 Streaming Tier (`saltation-iggy`)

To deploy the dedicated Apache Iggy `0.9.0` streaming node(s) natively without Docker (isolated from batch storage/compute nodes), add one or more Ubuntu 24.04 VMs to the `iggy` Ansible group in `vms.tfvars.json`, define `iggy_root_password` in `~/.config/saltation-lab/secrets.yml` on `lab-controller`, and run:

```powershell
.\lab.cmd configure <path-to-saltation>\infra\lab\ansible\iggy.yml
```

The playbook builds `iggy-server`, `iggy-connectors`, and `libiggy_connector_iceberg_sink.so` from `apache/iggy` tag `server-0.9.0`, configures `iggy-server.service` with `LimitMEMLOCK=infinity`, and verifies `http://127.0.0.1:3000/ping`. To enable Phase 1 Dual-Sink on `saltation-bank`, set `IGGY_HTTP_URL=http://<iggy-ip>:3000` and `IGGY_PASSWORD=<iggy_root_password>` in `saltation-bank.service`.

## Optional Stage 10 Lakehouse Tier (saltation-lake & iggy-connectors)

Add one Ubuntu 24.04 x86-64 VM to the `lake` Ansible group in `vms.tfvars.json`. The playbook uses that inventory entry's `ansible_host` as the Lakehouse address. Pass `-e "lake_lan_ip=<lake-lan-ip>"` if the guest uses a separate LAN address for service traffic.

Extend `~/.config/saltation-lab/secrets.yml` on `lab-controller` with these single-line YAML strings and keep the Stage 9 `iggy_root_password` entry.

- `rustfs_access_key` and `rustfs_secret_key` provide the S3 credentials for RustFS, bootstrap, and the Iceberg sink. When rotating the keys, update the existing Lakekeeper warehouse's stored S3 credential as part of the rotation.
- `lakekeeper_pg_password` authenticates Lakekeeper to its dedicated PostgreSQL role and database.
- `lakekeeper_pg_encryption_key` protects stored Lakekeeper credentials. Keep the same key across redeployments with the same catalog database.

Before deployment, restrict inbound TCP `8181` (Lakekeeper catalog and management API) and `9000` (RustFS S3) to the Iggy VMs and trusted Lakehouse clients. Restrict `9102` to trusted metrics collectors. Keep those listeners off public routes, reverse proxies, and tunnels. PostgreSQL listens on `127.0.0.1:5432` inside the lake VM. The RustFS console and the connectors HTTP API are disabled.

Use `saltation-lake` as a regular S3 bucket and use Lakekeeper for all Iceberg catalog operations. RustFS 1.0.7 always registers `/iceberg/v1` and `/_iceberg/v1` on its S3 listener. The playbook sets `RUSTFS_CONSOLE_ENABLE=false` and `RUSTFS_TABLE_CATALOG_CREDENTIAL_VENDING=disabled`. Keep the S3 listener on the private Lakehouse LAN address with the inbound restrictions above. Keep it off edge networks, reverse proxies, and tunnels, and leave RustFS table-bucket features unused. [RustFS 1.0.7 admin registration](https://github.com/rustfs/rustfs/blob/1.0.7/rustfs/src/admin/mod.rs) · [Credential vending settings](https://github.com/rustfs/rustfs/blob/1.0.7/scripts/table-catalog/README.md)

Run [`iggy.yml`](ansible/iggy.yml) for Stage 9 first. On the isolated Iggy broker used for Stage 10 smoke testing, create the `saltation` stream and `bank_events` topic with four partitions, seven-day message expiry, and a 2 GiB topic cap. The playbook checks for that topic through the local Iggy server before starting the connector.

The Stage 10 bank's Iggy publisher already stringifies `payload` and copies the original `saltation.log/1` JSON verbatim into `raw_json`. Keep Phase 1 Dual-Sink active after cutover, with the original full envelopes retained in MongoDB `bank_logs.events`.

Before running the playbook on a broker with retained Stage 9 messages, keep the connector stopped and quiesce Stage 9 Iggy publishing while MongoDB delivery continues. Record the last legacy offset and collect the retained `event_id` values on each partition with a read-only poll under a separate consumer identity. Create the `saltation-bronze` group if needed, store and verify each nonempty partition's last legacy offset as the group's checkpoint, then resume Iggy publishing with the Stage 10 bank. The connector starts after each checkpoint. Leave empty partitions and fresh topics without checkpoints, and preserve the group's offsets on ordinary restarts.

The VMware lab runner transfers the playbook's directory to its controller, so stage [`lakehouse.yml`](ansible/lakehouse.yml) and its bootstrap script together. From the Windows `win-vmware-lab` checkout in PowerShell, substitute the path to your Saltation checkout.

```powershell
$saltation = '<path-to-saltation>'
$stage10 = Join-Path $env:TEMP ('saltation-stage10-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $stage10 | Out-Null
Copy-Item (Join-Path $saltation 'infra\lab\ansible\lakehouse.yml') $stage10
Copy-Item (Join-Path $saltation 'scripts\ops\bootstrap_lakehouse.py') $stage10
.\lab.cmd configure (Join-Path $stage10 'lakehouse.yml')
```

The playbook waits for RustFS and Lakekeeper, bootstraps the `saltation-lake` bucket and `saltation` warehouse, then starts `iggy-connectors.service` on the Iggy VMs. It reads the local broker at `127.0.0.1:8090` and subscribes to `saltation/bank_events`.

From a trusted client, check the catalog table and its active schema. Set `LAKE_LAN_IP` to the address used by the playbook.

```bash
set -euo pipefail
catalog="http://${LAKE_LAN_IP:?Set LAKE_LAN_IP}:8181/catalog/v1"
prefix=$(curl -fsS "$catalog/config?warehouse=saltation" | jq -er '(.overrides.prefix // .defaults.prefix // "saltation") | @uri')
curl -fsS "$catalog/$prefix/namespaces/bronze/tables/raw_bank_events" \
  | jq -e '.metadata as $m | $m.schemas[] | select(."schema-id" == $m."current-schema-id")'
```

For ingest verification, send a smoke event through the Stage 10 bank on an isolated Iggy broker with `saltation/bank_events` present. Use an Iceberg reader configured with the `saltation` warehouse, the Lakekeeper `/catalog` endpoint, and path-style S3 access with the lab credentials. Read `bronze.raw_bank_events` by the smoke event's `event_id` and verify the string payload and full `raw_json` envelope. Check `journalctl -u iggy-connectors` on the Iggy VM if the row is missing.

After startup, reconcile MongoDB `_id` values against distinct Bronze `event_id` values over the same settled `recorded_at` window, including the MongoDB-only cutover interval. Repeat daily because the connector can commit offsets before Iceberg writes succeed. Repair any sink errors, then export the missing IDs from `bank_logs.events` as full documents in relaxed JSON Lines. Remove only MongoDB's `_id`, preserve the original `event_id` and every envelope field, serialize that envelope into `raw_json`, and stringify `payload` using the bank's rules. Append the re-encoded records to `saltation/bank_events` as new messages. Run the shared encoder and POST commands on the Iggy VM with `IGGY_HTTP_URL=http://127.0.0.1:3000` and a broker login token. Requery Bronze after each batch and retry only IDs that are still absent. Use MongoDB to recover messages already evicted from Iggy. [Bronze cutover and replay commands](../../docs/dev-host.md#bronze-cutover-and-replay)

## Step 5: Graceful Shutdown and Cleanup

Stop application/driver VMs before stateful database VMs. Never use `--hard` on database nodes without explicit confirmation, and always preview `destroy` with `--dry-run`:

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
