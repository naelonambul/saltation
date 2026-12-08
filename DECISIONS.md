# Decisions

## 2026-12-01 — Use Classic by default on OCI ARM64

Use Classic as the OCI ARM64 MLOps deployment so it has one supported pipeline and operator path. [PR #91](https://github.com/naelonambul/saltation/pull/91)

## 2026-12-06 — Add passive IDS and ONNX scoring

Use Snort 3 as a passive IDS and carry its events through the Classic Spark/YARN Bronze and Silver pipeline. Use the Rust `saltation-ids` ONNX scorer for decisions from the trained model. This gives the bank a security data path without putting the detector inline. Status: Snort 3, Alloy, Security Silver, and offline `ids-baseline` training are wired for OCI Compose, and `saltation-ids` is delivered as a pure-Rust library verified in CI; live Kafka consumer integration (`detect/`) remains planned Stage 12 work. [PR #135](https://github.com/naelonambul/saltation/pull/135), [PR #136](https://github.com/naelonambul/saltation/pull/136)

## 2026-12-06 — Retire the optional Rust platform

Keep Classic as the deployment platform and remove the optional Rust stack to avoid maintaining two paths. Keep the Rust `saltation-ids` scorer and test it in CI. [PR #137](https://github.com/naelonambul/saltation/pull/137)

## 2026-12-06 — Run the bank as a modular monolith

Replace internal `bank-core` HTTP RPC with in-process calls. Keep the bank’s module boundaries while removing the private network boundary and split-process operational complexity. [PR #138](https://github.com/naelonambul/saltation/pull/138)

## 2026-12-06 — Focus generator and loadtest on MLOps

Simplify `generator` and `loadtest` around synthetic data generation and the workloads needed for MLOps validation. [PR #139](https://github.com/naelonambul/saltation/pull/139)

## 2026-12-06 — Adopt the Issue #64 template workflow

Upgrade from Saltation `5cfb287` to template `96b6d732d90970972e857e5a5405f8624a6714b7`. Retire `changes/` and `scripts/repo.py` and keep historical packets in Git history. Record product requirements in root documents, material choices here, and verification and rollback in PRs. Run product checks directly in CI and preserve trusted-base routing, Oracle OTN disclosure checks, and the required `summary`. [Template issue #64](https://github.com/naelonambul/sdlc-project-template-agent/issues/64)
