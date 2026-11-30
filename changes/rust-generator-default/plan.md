# Implementation Plan

## Summary

Qualify one immutable ARM64 Rust generator image on OCI and make the verified image the documented default for fresh synthetic runs. The qualification uses 20,000 newly seeded customers and nine complete backfill dates on the isolated Bank business clock. The 365-business-day backfill and 24-hour live run are tracked in the extended milestone.

## Files and components that change

- `infra/compose/oci-generator.yml` supplies the digest-pinned image and Linux ARM64 platform for the OCI generator service. It disables the Python build for that invocation and shares the Bank's maintenance setting. The service inherits its networks, secrets, logging and resource limits from the selected OCI stack.
- `generator/tests/oci-default-qualification.sh` and any required proof helpers in `generator/tests/default_qualification/` run the preflight, qualification and evidence checks. They reuse the budget auditor and the existing candidate proof's Bank and truth contracts.
- `docs/dev-host.md` and `generator/README.md` document the fresh OCI entry point, exact image provenance, budget checks, resumption and rollback. `spec.md` carries forward the approved packet specification.

## Order of work

1. Add `infra/compose/oci-generator.yml` and the qualification harness. Require an explicit immutable digest, check the loaded image identity and architecture, and render the isolated Compose project before startup. Inspect the generator service only so rendered credentials stay out of evidence. Prove the resulting OCI service has the same limits before and after applying the overlay with `generator/tests/oci-default-qualification.sh preflight` and `python3 scripts/ops/check_compose_budget.py static`.
2. Complete the harness and helpers. On the Mac mini, run `bash -n generator/tests/oci-default-qualification.sh` and exercise the read-only preflight and evidence assertions against a small disposable run with the same image. On OCI, run `generator/tests/oci-default-qualification.sh qualify` against a newly created project with unique Oracle and Mongo volumes, its own Bank clock, and any host bindings restricted to loopback. Reproduce the regular active OCI service profile and quotas, including observability, and account for the actual edge connector without routing traffic to the fixture. Preflight tool exclusivity, host capacity, target project ownership, credentials and effective cgroup limits. Audit the runtime before launch with `--plan-driver generator` and while the generator is active with `--effective`. Serialize driver launches through the shared operator session. Use the existing host image transfer path if the digest is absent, then run that image locally by digest.
3. Run the nine-date workload in the qualification project when preflight passes. Capture time and resources separately for provisioning and backfill. Seed through the normal Bank path with N-6 Argon2 settings, use fixed seed and default amplification and workers, enable normal activity, and start with backfill quotas `{"A":2,"B":2,"C":2,"D":1,"E":2,"F":2,"G":2,"lookalike":7}`. Check schedule feasibility, record the resulting planned credits and pin the input before starting the measured run. Use `run-backfill --days 9` to drive the isolated business clock through the ninth daily close and drain the outbox. Run `generator/tests/oci-default-qualification.sh verify` against the captured OCI evidence.
4. Verify fault coverage independently. Compare the exact digest and recovery scenarios with the existing `generator/tests/oci-candidate.sh` evidence for cutover loss and owner fencing. Rerun that proof if the digest or evidence is missing. Run the Rust `stage6_recovery` tests for maintenance admission and hysteresis. Use the qualification harness's `fault-outbox` mode in a separate disposable project to stop MongoDB during active backfill, prove generator admission pauses, verify the 4 GB ceiling, restore MongoDB and prove full delivery and reconciled completion. Correlate the observed pause with the Bank's outbox signal and prove restart recovery if journal access is interrupted. Reuse the established `scripts/dev/it-oracle.sh outbox-outage` evidence path for Bank relay checks as applicable.
5. After the OCI evidence passes, update `docs/dev-host.md`, `generator/README.md` and `spec.md`. Make the OCI overlay the standard command for a fresh run and make its qualified digest explicit in the launch configuration. Document the original Python command for its existing run IDs and the explicit image path for resuming Rust run IDs. Verify the rendered fresh OCI command selects the tested digest, the regular base and native x86-64 paths select Python, and existing run journals are respected. Run `python3 scripts/repo.py status --change rust-generator-default` and `python3 scripts/repo.py verify --change rust-generator-default --full`, review against `REVIEW.md`, and record the OCI evidence in the change review.

## Expected byproducts and cleanup

- Keep the implementation worktree `saltation-rust-generator-default` and branch with the change until review concludes. Preserve raw private evidence in `.evidence/benchmarks/rust-generator-default/<run-id>/` and repository check evidence in `.evidence/`. Append redacted proof summaries to the review record. Evidence includes the workload identity, OCI image and limits, timestamps, metrics, Docker events, failure diagnostics and reconciliations.
- Use task-owned Compose projects with a generated `saltation-rust-qualification-` identifier, unique fixture volumes and private configuration staged outside the tracked tree. Record real container, network and volume IDs along with sampler processes and any temporary loopback registry or transferred image. Stop the recorded sampler processes at run end. Keep failed fixtures available for diagnosis. After evidence capture, remove task-created disposable resources only after checking ownership and use. Retain the qualified image used by the OCI launch path. A mistaken project or volume ID would risk deleting an existing ledger or journal.

## Tests and proof

- Record the actual OCI topology, configured and effective CPU/memory limits, host headroom, lifecycle events, resource peaks, health, restarts, Bank clock state and outbox trend. A health loss, unexpected restart, OOM, sustained backlog growth or failure to drain fails the qualification.
- Verify that 20,000 customers were cold-provisioned, every persona was active and every planned scenario earned its credit. Check all nine daily closes and the rollover close in live mode, including N-5 ledger reconciliation and timestamp boundaries. Reject unplanned declines, missing steps, unresolved operations and mismatched required labels. Check that eligible completed normal-operation rows were pruned across the seven-day boundary and retained checkpoints agree with Oracle and Mongo evidence. Reconcile request-correlated events and confirm zero undelivered outbox rows.
- Capture independent cutover recovery, owner fencing and outbox fault results. Record the exact digest, command, observed failure, recovery and evidence path for each proof. The extended milestone is scheduled separately from this change.

## Risks and mitigations

- A second full stack or an overlapping driver may exceed OCI capacity. Inspect inventory and run an effective budget check before launch and during the run. If there is no suitable window, defer qualification until the scheduled services leave sufficient headroom. Preserve existing volumes and clocks.
- A Mongo outage may interrupt journal reads before outbox hysteresis is exercised. Establish from Bank backlog and generator evidence where dispatch stopped. Use a task-scoped fault control to hold Mongo event delivery independently of the truth store if required to reach the hysteresis boundary, and also exercise the real Mongo stop and restart. A transport failure alone does not prove backpressure.

## Rollback or recovery

If any OCI gate fails, retain logs and fixture state, and keep Python as the default pending a successful qualification. After switching, restore the documented Python command for new run IDs if rollback is needed. Resume existing runs only with the implementation and image associated with their original journal. Let the existing recovery and fencing workflow handle interrupted ownership and cutover.

## Open questions

None.
