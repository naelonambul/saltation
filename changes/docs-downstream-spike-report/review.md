# Review — `docs-downstream-spike-report`

- **Change-ID:** `docs-downstream-spike-report`
- **Scope:** `docs/downstream-stack-spike-report.md`
- **Evidence:** `.evidence/benchmarks/downstream-stack-spike/2026-11-28/summary.json` (raw captures) and `repo.py verify --change docs-downstream-spike-report` (`control-plane` passed).

## Findings & Checks

1. **OTN Benchmark Clause (`REVIEW.md`):** Verified — zero Oracle Database throughput, latency, wait times, execution-plan statistics, or Oracle-backed benchmark durations appear in `docs/downstream-stack-spike-report.md`.
2. **Privacy / Secrets Hygiene:** Verified — zero real hostnames, real LAN IPs, or credentials appear in tracked files.
3. **Measurement Fairness:** Initial 15-VM Classic measurement showed `80%–96%` host CPU due to YARN crash-looping under Java 17 without `--add-opens`. Switched cleanly to **Spark on YARN + HDFS** with JDK 17 `--add-opens` (Spark Standalone disabled, zero crash-loops) and re-ran the 15-VM Classic benchmark cleanly (`4%` idle / `13%` post-smoke CPU, `23.59 → 26.78 GB` host RAM, `5.15 GiB` downstream guest `used`, Spark on YARN 10K write `5.39s` / read `1.39s`); only the fair, verified numbers are reported.

## Disposition

Approved for PR (`control-plane` green, `repo.py status` ok).
