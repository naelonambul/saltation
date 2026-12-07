# Saltation VMware Lab (`x86_64` Native, Docker-Free)

Deploy Saltation without Docker on bridged Windows VMware Workstation guests with [win-vmware-lab](https://github.com/naelonambul/win-vmware-lab). The lab uses PowerShell 5.1, Terraform `elsudano/vmworkstation` via `vmrest`, and the Linux Ansible controller `lab-controller`.

## Topology (5 VMs, 14 vCPU / 20 GB RAM)

| VM | Image (`x86_64`) | vCPU / RAM / Disk | Ansible Groups | Services |
|---|---|---:|---|---|
| `saltation-oracle` | `oraclelinux-8` | 4 vCPU / 8 GB / 45 GB | `db`, `oracle` | Oracle Database 19c EE (`:1521/ORCLPDB1`), `SALTATION_DATA`, 4 GB-capped `OUTBOX_TS` |
| `saltation-mongo` | `ubuntu-24.04` | 2 vCPU / 4 GB / 30 GB | `db`, `mongo` | MongoDB 8.0 (`:27017`, WiredTiger 1.5 GB, `bank_logs` + `truth` user isolation) |
| `saltation-bank` | `ubuntu-24.04` | 4 vCPU / 4 GB / 30 GB | `app`, `bank` | Rust 1.99.1 `bank` in a single systemd unit, `saltation-bank.service` (`:8080`, `:9100`) |
| `saltation-web` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `web` | `nginx` Mobile SPA static server (`:8088`, pointing at `saltation-bank:8080`) |
| `saltation-gen` | `ubuntu-24.04` | 2 vCPU / 2 GB / 30 GB | `gen`, `generator` | Rust (`saltation-gen`) `/usr/local/bin/saltation-gen` |

Every VM attaches a Bridged NIC on `VMnet0` with a non-overlapping static LAN IP (`ip`, `gateway`, `dns` in `vms.tfvars.json`). The Ansible playbooks automatically fall back to `ansible_host` when no separate `lan0` NIC is present.

> **VMware Bridge Note:** Always run `.\lab.cmd network` before `setup` or `up` and confirm `vmnet0_bridge.resolved` is `true` on the active physical NIC. Never reset VMware networks.

## Prerequisites

1. A Windows x86-64 host with `win-vmware-lab`, prepared `ubuntu-24.04` and `oraclelinux-8` bases (`lab.cmd setup --image <image>`), and a running `lab-controller`. The preflight below must pass.
2. The owner-downloaded Oracle 19c EE RPM (`oracle-database-ee-19c-1.0-1.x86_64.rpm`) under the OTN developer license. Keep it untracked.
3. On `lab-controller`, as the `lab` user, create `~/.config/saltation-lab/secrets.yml` with mode `600` and the keys from [secrets.yml.example](secrets.yml.example). Use distinct quoted random hex strings for `sim_token` and `internal_token` to authenticate Bank and generator smoke requests on port 8080.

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

`wire-and-smoke.yml` discovers bridged IPs from facts, falls back to `ansible_host`, and accepts `oracle_lan_ip`, `mongo_lan_ip`, `bank_lan_ip`, and `web_lan_ip` overrides. The bank unit runs `/usr/local/bin/bank`.

The single `saltation-bank.service` listens on `:8080` and serves metrics on `:9100`. It connects to Oracle and MongoDB and runs the outbox relay. CORS allows the web VM origin, and logs are in `/var/log/saltation`. Set `kafka_brokers` in lab variables to configure optional Kafka brokers.

On upgrade, the playbook stops and disables the legacy `saltation-bank-core.service` if present, removes its unit and environment files, and reloads systemd after removal before restarting the combined service. This prevents two outbox relays from running together.

The playbook verifies `:8080/healthz`, Oracle readiness at `:8080/readyz`, `:9100/metrics`, HTTP 404 on `:8080/core/v1/healthz`, and `saltation-web:8088/healthz`. It then seeds 20 customers and 5 counterparties, switches the clock to `live`, drives transfers, and verifies MongoDB `bank_logs.events` and `truth.labels` counts.

## Step 5: Graceful Shutdown and Cleanup

Stop application/driver VMs before stateful database VMs. Never use `--hard` on database nodes without explicit confirmation, and always preview `destroy` with `--dry-run`:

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

Use the transfer harness in [loadtest](../../loadtest) and matched synthetic workloads when calibrating x86 allocations on the classic (`Kafka`, `Hadoop/HDFS`, `Spark`) stack. Establish a baseline with secret-free environment metadata, then vary one CPU or memory allocation at a time. Keep VM and driver placement fixed, repeat each candidate under the same offered load, reject under-delivery, and compare application errors, N-5 ledger correctness evidence, and host/guest health. Keep raw captures in ignored `.evidence/`, exclude Oracle Database measured performance figures from tracked files and PRs per `REVIEW.md`, and record OCI acceptance separately.
