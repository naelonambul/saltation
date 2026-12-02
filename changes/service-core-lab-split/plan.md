# Split VMware lab saltation-bank into saltation-bank-core and saltation-bank systemd services

## Summary

Align the VMware lab deployment (`infra/lab/`) with the two-process Docker Compose topology (PR #101) by splitting the single `saltation-bank.service` (`SALTATION_ROLE=all`) on the `saltation-bank` VM into two native systemd units running the same `/usr/local/bin/bank` binary:

- **`saltation-bank-core.service`** (`SALTATION_ROLE=core`): binds Core RPC strictly to loopback (`SALTATION_CORE_RPC_ADDR=127.0.0.1:8082`) and Core metrics to `127.0.0.1:9101`, writes logs to `/var/log/saltation-core`, and owns Oracle migrations, rollover, and the single MongoDB outbox relay.
- **`saltation-bank.service`** (`SALTATION_ROLE=service`): depends on `saltation-bank-core.service`, connects to `http://127.0.0.1:8082` with `SALTATION_CORE_RPC_TOKEN`, retains `:8080`, `:8081`, and `:9100` for `saltation-web` and `saltation-gen`, writes logs to `/var/log/saltation`, and drops outbox-relay `MONGO_*` environment variables.

Rejected alternative: provisioning a separate `saltation-bank-core` VM in `vms.tfvars` now would require extra VM RAM/CPU and LAN mTLS/firewall setup before the lab host layout changes; two systemd units on `saltation-bank` over loopback match the approved rollout design.

## Files and components that change

- `infra/lab/secrets.yml.example`: documents `core_rpc_token: REPLACE_WITH_RANDOM_HEX`.
- `infra/lab/ansible/wire-and-smoke.yml`:
  - Ensures `/var/log/saltation` and `/var/log/saltation-core` exist owned by `lab:lab`.
  - Writes `/etc/saltation-bank-core.env` (mode `0600`, `no_log: true`) with `SALTATION_ROLE=core`, `SALTATION_CORE_RPC_ADDR=127.0.0.1:8082`, `SALTATION_CORE_RPC_TOKEN={{ core_rpc_token }}`, `SALTATION_METRICS_ADDR=127.0.0.1:9101`, `SALTATION_LOG_DIR=/var/log/saltation-core`, Oracle, and MongoDB relay settings.
  - Installs and starts `saltation-bank-core.service` and waits for `http://127.0.0.1:8082/core/v1/healthz` with `X-Core-Token` (`no_log: true`).
  - Updates `/etc/saltation-bank.env` (mode `0600`, `no_log: true`) to `SALTATION_ROLE=service`, `SALTATION_CORE_RPC_URL=http://127.0.0.1:8082`, `SALTATION_CORE_RPC_TOKEN={{ core_rpc_token }}`, `SALTATION_METRICS_ADDR=0.0.0.0:9100`, `SALTATION_LOG_DIR=/var/log/saltation`, and removes `MONGO_*` relay vars.
  - Updates `saltation-bank.service` to depend on `saltation-bank-core.service` (`After=`/`Wants=`), verifies `http://127.0.0.1:8080/readyz`, `http://127.0.0.1:9100/metrics`, and `http://127.0.0.1:9101/metrics`.
  - Adds a negative reachability check from `saltation-gen` confirming `http://{{ effective_bank_ip }}:8082/core/v1/healthz` is unreachable over LAN before running the 5-VM smoke test.
- `infra/lab/README.md`: updates the `saltation-bank` VM table entry, Step 4 description, and secrets notes for the two-service loopback split.

## Order of work

1. Delegate edits to `gpt-6.2-astra` (`low` effort) strictly within `write_scope`.
2. Validate YAML syntax (and `ansible-playbook --syntax-check` if available in the environment) and check `repo.py status`.
3. Commit locally via `agent-git`, run `python3 scripts/repo.py verify --change service-core-lab-split --full` (or full verification to satisfy DoD), and run an independent read-only review with `gpt-6.2-astra` (`low`).

## Expected byproducts and cleanup

- Dedicated worktree `/Users/ckh/repos/saltation-service-core-lab-split` holds source, local commits, and approval artifacts.
- Task-local verification evidence stays in `.evidence/`.

## Tests and proof

YAML parsing validation on `infra/lab/ansible/wire-and-smoke.yml` and `infra/lab/secrets.yml.example`, `repo.py status --change service-core-lab-split`, and full `repo.py verify --change service-core-lab-split --full` (29/29 checks). Note: live 5-VM VMware Workstation execution requires the Windows VMware lab host and is not runnable on the Mac mini verification host.

## Risks and mitigations

- **Port and log-file collision on shared VM**: Assign distinct metrics ports (`:9100` for service, `127.0.0.1:9101` for core) and distinct log directories (`/var/log/saltation` and `/var/log/saltation-core`) so both processes run side-by-side cleanly.
- **Secret exposure in Ansible logs**: Mark all env-file copy tasks and authenticated `/core/v1/healthz` checks with `no_log: true`.
- **Single outbox relay ownership**: Remove `MONGO_*` vars from `/etc/saltation-bank.env` so only `saltation-bank-core.service` connects to MongoDB `bank_logs`.

## Rollback or recovery

Revert the commit(s) on `change/service-core-lab-split` to restore the single `saltation-bank.service` (`SALTATION_ROLE=all`) playbook.

## Open questions

None for the VMware lab two-systemd-unit split.
