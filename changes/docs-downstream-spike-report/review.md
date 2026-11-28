# Review — `docs-downstream-spike-report`

- **Change-ID:** `docs-downstream-spike-report`
- **Scope:** `docs/downstream-stack-spike-report.md`
- **Evidence:** `.evidence/benchmarks/downstream-stack-spike/2026-11-28/summary.json` (raw captures) and `repo.py verify --change docs-downstream-spike-report` (`control-plane` passed).

## Findings & Checks

1. **OTN Benchmark Clause (`REVIEW.md`):** Verified — zero Oracle Database throughput, latency, wait times, execution-plan statistics, or Oracle-backed benchmark durations appear in `docs/downstream-stack-spike-report.md`.
2. **Privacy / Secrets Hygiene:** Verified — zero real hostnames, real LAN IPs, or credentials appear in tracked files.
3. **Measurement Fairness:** Initial 15-VM Classic measurement showed `80%–96%` host CPU due to unused YARN daemons crash-looping under Java 17 while Spark Standalone was active. Unused YARN services were disabled and the 15-VM Classic benchmark was re-run cleanly (`14%` idle / `21%` post-smoke CPU, `24.11 → 24.14 GB` host RAM, `4.36 GiB` downstream guest `used`); only the fair, verified numbers are reported.

## Disposition

Approved for PR (`control-plane` green, `repo.py status` ok).
