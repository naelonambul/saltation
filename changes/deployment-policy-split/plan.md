# Implementation Plan

## Summary

Publish the approved deployment policy in the root baseline. Both environments target Rust applications with Kafka, Hadoop HDFS, Iceberg, and Spark on Hadoop YARN. OCI ARM64 uses Docker Compose and is validated first. The x86-64 VMware lab uses Terraform and Ansible. Container CPU and memory limits on OCI are derived from representative workload measurements and applied before regular operation.

Use separate implementation changes for the OCI and x86-64 rollouts. The OCI change will establish the Kafka-to-Bronze path, prove Spark execution on YARN and Iceberg snapshot readback, and set Compose resource ceilings from sizing evidence. The x86-64 change will carry the same event and snapshot checks into the native VMware deployment.

## Files and components that change

- `intent.md` and `spec.md` receive the approved copies from this packet.
- `changes/deployment-policy-split/` holds approvals and the implementation review. Application code, deployment templates, and live environments are outside this packet's write scope.

## Order of work

1. After plan approval, confirm `readiness=ready` with `python3 scripts/repo.py status --change deployment-policy-split`.
2. Copy the approved intent and spec to `intent.md` and `spec.md`. Verify exact bytes with `cmp intent.md changes/deployment-policy-split/intent.md && cmp spec.md changes/deployment-policy-split/spec.md` and rerun the status check.
3. Review the baseline diff against `REVIEW.md` and verify scope with `git diff --check` and the status check. Commit the baseline and packet. Run `python3 scripts/repo.py verify --change deployment-policy-split --full`, record the reviewed implementation and evidence in the packet's `review.md`, and rerun full verification on the final commit before requesting merge review.

## Expected byproducts and cleanup

- Retain the runs produced by `repo.py verify` under `.evidence/<run>/` as evidence for this change. Keep evidence and logs out of Git. Record exact run directories in the review.
- If full verification requires a separate checkout or an isolated integration stack, record the exact checkout and Compose project IDs when created. Remove only the task-owned checkout and integration resources after retaining evidence and checking that nothing depends on them. Existing service data, caches, and environments belong to their existing owners.

## Tests and proof

- Status must pass and report `readiness=ready`. The root baseline artifacts must match the approved packet copies byte for byte.
- The final commit must have a complete `repo.py verify --change deployment-policy-split --full` run with no failed, blocked, or unrun check. That verifies the baseline update against the current repository. Runtime proof for Kafka, Bronze, YARN, and OCI resource sizing belongs to the rollout changes.

## Risks and mitigations

- The approved documents describe the target deployment while the source describes the running implementation. Sequence the rollout changes with OCI first. Each rollout plan records its cutover proof and how existing event history is retained.
- The OCI rollout measures each supported workload combination with the other host services present and sets limits that leave headroom. YARN scheduler allocations are part of that sizing evidence.

## Rollback or recovery

Restore the prior baseline through a new intent change if the policy is withdrawn after merge.

## Open questions

- Decide the Iceberg catalog, Bronze ingestion mode and recovery window, and YARN allocations as part of the OCI rollout. Derive Compose limits from the resulting measurements.
