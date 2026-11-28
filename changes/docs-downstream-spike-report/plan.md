# Implementation Plan

## Summary

Record the pre-Stage-9 downstream stack verification and resource-calibration findings in `docs/downstream-stack-spike-report.md`, backed by raw measurement evidence stored in gitignored `.evidence/benchmarks/downstream-stack-spike/2026-11-28/summary.json`.

The document covers:
1. **x86-64 native (`win-vmware-lab`, Docker-free)** single-VM, 3-VM role-separated (+ 5 core VMs = 8 VMs), Classic 6-VM cluster (`Kafka 4.0.0` KRaft 3-node + `Hadoop 3.4.1` HDFS/YARN + `Spark 3.5.5` 3-node), and symmetric 11-VM comparisons (`5 core + 6 Classic` vs `5 core + 6 Rust`).
2. **OCI ARM64 (`infra/compose/` Docker Compose)** isolated Rust 4-pack spike and combined 14-container co-existence (`9 core/obs/edge + 5 Rust 4-pack`).
3. **Verified operational configuration findings** (6 concrete items for Stages 9–11: Iggy `io_uring` seccomp, `IGGY_PATH` & `IGGY_NODE_ADVERTISED_ADDRESS`, native build deps, Lakekeeper metrics port `9102`, `pysail==0.7.3` ARM64 wheel, `TZ=UTC` Iceberg `Timestamptz` requirement).

Strict compliance with `REVIEW.md`:
- Zero Oracle Database throughput, latency, wait times, execution-plan statistics, or Oracle-backed benchmark durations/extrapolations.
- Zero real hostnames, real LAN IPs (RFC 5737 `192.0.2.x` placeholders only), or credentials.

## Files and components that change

- `docs/downstream-stack-spike-report.md`: new documentation report summarizing the x86-64 and OCI ARM64 downstream stack spike results and operational findings.

## Order of work

1. **Write `docs/downstream-stack-spike-report.md`**
   - Files: `docs/downstream-stack-spike-report.md`.
   - Proof: `python3 scripts/repo.py status --change docs-downstream-spike-report && python3 scripts/repo.py verify --change docs-downstream-spike-report --full`.
2. **Review against `REVIEW.md` (OTN clause, privacy/placeholders) and commit `review.md`**
   - Proof: `python3 scripts/repo.py verify --change docs-downstream-spike-report --full`.

## Expected byproducts and cleanup

- `.evidence/benchmarks/downstream-stack-spike/2026-11-28/summary.json`: gitignored raw measurement record; **retain** locally as verification evidence.
- `.evidence/<run-id>/`: gitignored `repo.py verify` evidence; **retain** until PR merge.

## Tests and proof

- `python3 scripts/repo.py status --change docs-downstream-spike-report`
- `python3 scripts/repo.py verify --change docs-downstream-spike-report --full` (`control-plane` passes)

## Risks and mitigations

- **Accidental inclusion of Oracle benchmark metrics or real LAN IPs/hostnames:** Verify with `rg` over `docs/downstream-stack-spike-report.md` before committing and during review.

## Rollback or recovery

- Standard `git revert` of the squash commit removes `docs/downstream-stack-spike-report.md`.

## Open questions

- None.
