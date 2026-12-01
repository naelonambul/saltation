# Classic deployment diagrams

## Summary

Document the shared Classic data flow and its OCI ARM64 and VMware x86-64 deployments in one Markdown file. Use the merged product specification, the OCI operations runbook, and the approved VMware six-node rollout with its lab evidence.

## Files and components that change

Add `docs/architecture/classic-deployment.md` with three Mermaid diagrams and short captions.

- Shared flow. Show Oracle ledger and outbox, delivery to MongoDB and Kafka, Spark Bronze ingestion on YARN, and the Iceberg warehouse and durable checkpoint on HDFS. Show the independent Kafka consumer for real-time detection.
- OCI ARM64. Show one OCI host, private Compose networking, a persistent single broker, and on-demand HDFS and YARN batch services backed by persistent volumes. Mark the three-node verification overlay as a separate profile.
- VMware x86-64. Show three Kafka/KRaft VMs and three DataNode/NodeManager VMs with guest-local disks. Label `data-1` as the NameNode, ResourceManager, and Spark submit host. Show the provisioned topology as validated in the lab and pending merge. Mark the common Windows host and physical SSD boundary.

## Order of work

1. Write the diagrams in `docs/architecture/classic-deployment.md`. Compare the roles, flows and storage boundaries against `spec.md`, `docs/oci-classic-rollout.md` and the x86 rollout plan. Parse or render all three diagrams and run `git diff --check`.
2. Run `python3 scripts/repo.py status --change classic-deployment-diagrams`. On the clean commit, confirm docs-only routing with `python3 scripts/oracle_pr_route.py --local-change classic-deployment-diagrams` and run `python3 scripts/repo.py verify --change classic-deployment-diagrams` under the documented completion procedure.

## Expected byproducts and cleanup

Retain local verification evidence under `.evidence/`. Remove any temporary diagram render files created outside the checkout after checking the output.

## Risks and mitigations

Label the OCI validation overlay, the VMware rollout status, and the shared physical failure boundary explicitly so logical replication and guest-level recovery remain distinguishable from whole-host recovery. Use primary repository references for topology claims.

## Rollback or recovery

Revert the documentation change.
