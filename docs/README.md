# Supporting Documentation

`docs/` contains long-lived supporting, reference, research, architecture, decision-history, and historical material.

It is not the active SDLC authority.

When documentation conflicts with the human owner's explicit decision, `AGENTS.md`, the root baseline, or an approved change packet, stop and surface the conflict rather than treating `docs/` as an override.

Create subdirectories such as `architecture/`, `decisions/`, `research/`, or `history/` only when the project has real content for them.

## Guides in `docs/`

- [Classic deployment architecture](architecture/classic-deployment.md) — OCI ARM64 single-host and Windows VMware x86-64 Classic topologies
- [Development host](dev-host.md) — local Mac/Colima application setup, Classic ML baselines, optional `detect/` + Admin triage dev setup, and CI check commands
- [OCI Classic rollout](oci-classic-rollout.md) — OCI Compose overlays (`classic`, `security`, optional `detect`), Spark/Iceberg batch phases, and qualification evidence
- [Host setup](host-setup.md) — GitHub Actions self-hosted runner and OCI host provisioning
- [Terraform & Ansible roles](infra-terraform-ansible.md) ([한국어](infra-terraform-ansible.ko.md)) — OCI IaC (`infra/terraform/oci/`) and Linux host hardening / `nftables` firewall (`infra/ansible/`)
- [Agent testing](agent-testing.md) — agent verification and test workflow guidance
- [Detect LLM & A2UI evaluation](detect-llm-evaluation.md) ([한국어](detect-llm-evaluation.ko.md)) — Cloud (`gpt-6-luna`) vs. local (`Qwen`) decision scoring, cloud and local (`Qwen`, `Gemma 4`) A2UI v1.0 generation, and single-GPU co-residency benchmarks

## Component & Infrastructure Runbooks

- [Oracle 19c EE image](../infra/oracle/README.md) — ARM64 container build and DB setup
- [VMware x86-64 lab](../infra/lab/README.md) — Terraform + Ansible native lab (including 3-node Kafka and HDFS/YARN)
- [Cloudflare edge](../infra/cloudflare/README.md) — Tunnel and Workers configuration
- [Synthetic generator](../generator/README.md) — customer seeding, simulation, and qualification
- [Loadtest driver](../loadtest/README.md) — transfer load driver and OCI Classic run instructions
- [Oracle tuning scripts](../scripts/dev/oracle-tune/README.md) — read-only SQL/index diagnostic toolkit
