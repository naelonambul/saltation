# Terraform & Ansible Roles

[한국어](infra-terraform-ansible.ko.md)

This guide explains how Saltation divides infrastructure work across **Terraform**, **Ansible**, and container runtimes (**Docker Compose**).

## 1. Layer Boundaries

| Layer | Tool | What It Owns | Where It Lives |
|---|---|---|---|
| Cloud infrastructure (IaC) | **Terraform** | OCI cloud resources outside the OS: VCN, subnets, gateways, route tables, security lists, compute instance, and block volume | `infra/terraform/oci/` |
| Linux host security & runtime | **Ansible** | Configuration inside the Linux OS over SSH: kernel hardening, SSH lockdown, `nftables` host firewall, and Docker/Compose checks | `infra/ansible/` |
| Application workloads | **Docker Compose** (OCI) | Running containers, service routing (`nginx`), and application lifecycle | `infra/compose/` |

> **Reverse proxy / Ingress vs. `nftables`:** An L7 proxy (such as `nginx`) routes HTTP/HTTPS traffic to services. Linux `nftables` enforces L3/L4 host-level packet filtering (default-drop ingress, port/CIDR allowlists, and timed IP blocking).

## 2. Terraform (`infra/terraform/oci/`)

Terraform declaratively models the existing OCI Always Free Ampere A1 Flex deployment (`VM.Standard.A1.Flex`, 4 OCPU / 24 GB RAM, 50 GB boot volume, 150 GB `ext_1` block volume, VCN, public/private subnets, gateways, route tables, and security lists).

### Key Safety Guardrails

- **Import, do not recreate:** Because OCI Always Free A1 Flex capacity is scarce, existing live resources are imported into local state rather than recreated.
- **`prevent_destroy = true`:** All 13 managed OCI resources declare `lifecycle { prevent_destroy = true }`, alongside `ignore_changes` on ForceNew compute/volume fields and display names/tags on network resources, so accidental `destroy` or replacement plans fail before execution while the lifecycle block remains in place.
- **No secrets in Git:** Real OCIDs, public IPs, and custom SSH ports stay in gitignored local files (`infra/terraform/oci/terraform.tfvars`, `*.tfstate*`, `infra/ansible/inventory.yml`, and `~/.oci/config`). Only `terraform.tfvars.example` and `inventory.example.yml` with placeholders are tracked.

### Common Commands

```bash
cd infra/terraform/oci
cp terraform.tfvars.example terraform.tfvars   # fill local-only values
terraform init
terraform validate
terraform plan                                  # verify 0 to destroy before any apply
```

## 3. Ansible (`infra/ansible/`)

Ansible connects to Linux hosts over SSH and idempotently enforces host security and runtime readiness. Running the same playbook repeatedly changes only what drifted.

### Roles

1. **`linux_hardening`** (`infra/ansible/roles/linux_hardening/`)
   - Ensures baseline packages (`ca-certificates`, `curl`, `nftables`).
   - Writes `/etc/sysctl.d/90-saltation-hardening.conf` (SYN cookies, loose reverse-path filtering `rp_filter=2` for VPN/multi-interface compatibility, ICMP redirect blocking, martian logging) while leaving IP forwarding untouched for container networking.
   - Installs `/etc/ssh/sshd_config.d/90-saltation-hardening.conf` (`PermitRootLogin no`, `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `X11Forwarding no`, `MaxAuthTries 4`), validates with `sshd -t`, and rolls back on failure.

2. **`nftables_firewall`** (`infra/ansible/roles/nftables_firewall/`) — *OPNsense-style Linux host firewall*
   - Manages a dedicated `table inet saltation_host` (`destroy table inet saltation_host`) and removes standalone global `flush ruleset` lines from `/etc/nftables.conf` to avoid wiping Docker's `iptables-nft` chains on stock reloads.
   - Default `input` policy is `drop` (`output` policy is `accept`), allowing only:
     - `lo` and `ct state established,related`
     - Essential ICMP/ICMPv6 and DHCPv4/v6 client replies
     - Configured SSH port (`saltation_ssh_port`, optionally restricted by `saltation_ssh_allowed_cidrs`)
     - Optional VPN interfaces (`saltation_vpn_interfaces`, e.g. `tun0`), Docker bridges (`docker0`, `br-*`), and `saltation_extra_tcp_ports`
   - Includes a timed IPv4 blocklist set (`@blocked_ipv4`, default timeout `1h`) with rate-limited drop logging, ready for future `detect/` block integration.
   - Validates with `nft -c -f` and persists across reboots via `saltation-host-firewall.service`.

3. **`oci_compose`** (`infra/ansible/roles/oci_compose/`)
   - Ensures `/etc/saltation` exists, verifies Docker Engine is active, and checks `docker compose version` without restarting running containers.

### Playbooks & Usage

- `infra/ansible/playbooks/oci.yml` — applies `linux_hardening`, `nftables_firewall`, and `oci_compose` to `oci_hosts`.
- `infra/ansible/playbooks/linux-base.yml` — applies `linux_hardening` and `nftables_firewall` to systemd-based Debian/Ubuntu Linux hosts with `nftables` (`destroy table` support) and non-root SSH access.

```bash
cd infra/ansible
cp inventory.example.yml inventory.yml          # local-only, gitignored
ANSIBLE_CONFIG=./ansible.cfg uvx --from ansible-core ansible-playbook -i inventory.yml --syntax-check playbooks/oci.yml
ANSIBLE_CONFIG=./ansible.cfg uvx --from ansible-core ansible-playbook -i inventory.yml --check --diff -K playbooks/oci.yml
```

## 4. Verified OCI Rollout Status

- **Terraform (`infra/terraform/oci/`):** Imported all 13 live OCI resources into gitignored local state; read-only `terraform plan` reported `0 to add, 0 to change, 0 to destroy`.
- **Ansible (`infra/ansible/playbooks/oci.yml`, 2026-12-13):** Applied live to the OCI ARM64 host (`ok=20, changed=10, failed=0`). Verified `saltation-host-firewall.service` active (`nftables v1.1.6`), fresh key-based SSH reconnect, and all co-hosted Docker containers remaining `Up` without restarts. Note: on a first-time host, `--check` stops at `systemd_service` because the unit file is not yet written to disk; running the apply creates and enables the service cleanly.
- **Runtime (`bank/` & `detect/`, 2026-12-14):** Deployed `38bff3a` on OCI ARM64 with Distroless `runtime-prod` (`bank` 62.3 MB, `detect` 49.2 MB), retired `bank-core`, reattached `snort`, and verified `/readyz`, `/healthz`, Kafka `security_events` (`saltation-detect`), and live `gpt-6-luna` (`/v1/decisions`, `/v1/responses`) with IP blocking off.
