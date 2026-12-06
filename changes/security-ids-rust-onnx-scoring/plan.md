# Implementation Plan

## Summary

Milestone 3B consumes a local Milestone 3A bundle and returns an advisory verdict for one identified security window. Start with a standalone Rust library and an offline caller. The root specification assigns live FDS inference and Kafka consumption to `detect/`. A crate in the bank workspace can prove parity and correlation without adding a detector to the HTTP request path.

## Files and components that change

For implementation, place a focused crate under `bank/crates/` with separate feature conversion, bundle scoring and pure correlation modules. The existing workspace glob includes it. Keep the bank binary's dependency tree and HTTP tests intact by exercising the crate directly. Keep fixture generation alongside the 3A tests in `ml/` and store one shared fixture inside the bank Docker build context. Update the workspace lockfile for the chosen backend. Any native runtime packaging belongs in an explicit opt-in build target.

## Order of work

1. Generate the reference bundle and enumerate its actual domain imports, operators, attributes, constants and tensor signatures. The exporter targets standard opset 17 and ML opset 3. Check emitted imports since conversion can select earlier versions. Include the singleton-training variant where the exporter rewrites a normalization node.
2. Prototype a CPU-only backend on native Apple Silicon and Linux ARM64 in the final Oracle Linux 9 slim stage. Use the same bundle and golden rows on each. Select one backend after recording the results below.
3. At load time validate contract version 1, ordered features, source types, null policy, threshold, signed-label mapping, supported imports and graph signatures against the manifest. Verify model SHA-256 before creating the session from those same bytes. Read a trusted local bundle. Bind audit records to its digest and version. Bound file size and batch size. Reject incompatible bundles with an explicit scoring error.
4. Read typed columns by name. Positions 0–4 are int64 connection_count_1m, distinct_dst_ips, distinct_dst_ports, total_orig_bytes and total_resp_bytes. Positions 5–7 are float64 mean_duration, max_duration and failed_conn_ratio. Positions 8–9 are int64 alert_count_1m and distinct_sid_count. Append mean_duration_missing and max_duration_missing in positions 10–11. Derive each flag before filling a null duration with positive zero. Reject other nulls, wrong types, nonfinite values and f32 overflow. Cast each source value directly to f32 without scaling. Feed `features[N,12]` and extract named outputs `scores` and `label`, each with one value per row in input order.
5. Correlate a scored window with explicitly matched bank evidence in memory. Use the UTC half-open minute and (sensor, source_host) key. Require a trusted mapping from bank request context to that key. Count distinct finalized login attempts once by request identity. Compute failed_login_ratio as failures divided by successes plus failures. Zero attempts yield an absent ratio. Accept an optional transaction FDS score with a declared scale, direction and policy threshold. Reject ambiguous matches, invalid scores and inconsistent IDS score/label pairs. Use only evidence available at the decision time. Keep bank evidence outside the 12-feature model.
6. Proposed advisory rule, pending owner review: network risk is a negative IDS label or alert_count_1m > 0. Bank risk is an observed login ratio meeting the policy's inclusive threshold and minimum attempt count, or a transaction score meeting its high-risk threshold on the declared scale. Return block when both groups flag, step_up when exactly one flags, and allow otherwise. Missing optional signals contribute no flag and appear as missing in the result. Return the window key, evidence counts, ratio, scores, label, matched reason codes in fixed order, policy version and bundle identity. Snort contributes to model features already, so the two network flags count as one group.

## Runtime decision

| Candidate | Fit and evidence required |
|---|---|
| Rust `ort` with CPU ONNX Runtime | First candidate because 3A already checks the full graph with Python ONNX Runtime. Pin compatible binding and native library versions with ML kernels enabled. A shared build requires a matching dylib or so and its C++ runtime dependencies. The current final image copies only the bank executable. Stage verified ARM64 artifacts explicitly and check loader resolution with otool or ldd. Static linking shifts native code into the binary and requires compatible archives and linker settings. |
| tract-onnx | Could avoid shipping ONNX Runtime. Inspect the pinned ML operator registry for the exact regressor, attribute forms and surrounding standard operators. Require import, optimization and inference on the actual graphs. General ONNX or tree-classifier support establishes insufficient coverage. [Upstream ML operators](https://github.com/sonos/tract/tree/main/onnx/src/ops/ml) |
| Narrow Rust protobuf evaluator | Consider if native packaging fails and tract lacks coverage. Decode a bounded, explicitly supported graph subset. Validate indices, branches, leaf aggregation and constants, then execute normalization, offset, comparison and signed-label operations in graph order. Reject unknown variants. This can reduce shipped dependencies but makes converter changes and arithmetic fidelity our maintenance responsibility. [ONNX regressor semantics](https://onnx.ai/onnx/operators/onnx_aionnxml_TreeEnsembleRegressor.html) |

Record stripped executable, native library and final image byte deltas against the default release. Exercise Cargo's locked release build, ARM64 GNU lld flags and single-job Docker builder. Pre-stage pinned crates, toolchain, base layers and any checksum-verified native SDK before a network-disabled build and runtime smoke test. Cargo.lock alone cannot supply a native download. Record missing artifacts or incompatible glibc/C++ symbols as failed gates. No target or footprint claim precedes execution.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Synthetic bundle, golden rows and provenance | ML and Rust maintainers | Versioned with parity tests | Reviewed contract replacement | Loss of reproducibility |
| Candidate builds and images | Spike runner | Through comparison | Remove run-owned outputs after recording measurements | Shared build caches may serve other jobs |

## Tests and proof

- Generate deterministic synthetic train and held-out rows using the 3A split, matrix and fit/export paths, fixed cutoff, seed and recorded package versions. Freeze typed raw rows (lossless int64), all 12 f32 bit patterns, Python CPU ONNX scores and labels, and sklearn decision scores and predictions from the same fit. Record digests. Regenerate twice and compare fixture contents. Rust tests read the frozen bytes without Python.
- Compare every feature with f32::to_bits. Include mixed null durations, observed positive and negative zero, alert-only windows and integer rounding around 2^24. Reject nonfinite and overflowing inputs. For singleton and batch inference require finite outputs, maximum absolute error <= 1e-5 against each reference with zero relative allowance, and 100% exact signed-label agreement. Require score < 0 to yield -1, otherwise +1. Exercise an exact-zero end-to-end case with the 3A singleton bundle and threshold tests for both signed zeros and adjacent representable values. Record worst row and mismatch counts per target.
- Table-test all four ML/Snort combinations against bank risk, inclusive thresholds, insufficient attempts, absent FDS, replayed attempts, adjacent minutes and ambiguous identities. Assert verdict and audit fields. Corrupt the model or contract and assert explicit failure.
- Compare baseline bank load with the same workload plus scoring under a shared 0.55 vCPU / 512 MiB cgroup on Linux ARM64. Reuse one session, one inference thread and bounded batches. Record cold load, sustained throughput, scoring and HTTP p95 latency, throttling, peak cgroup memory and OOM events. Require completion at the agreed offered load without OOM, growing backlog or bank request failures. Run existing bank tests and the default-image smoke path. Obtain independent review of the parity oracle, join semantics and policy before acceptance.

## Risks and mitigations

A numerically close score can cross zero. Treat any label mismatch as a failed candidate. Shared hosts can combine unrelated users' activity. Require attributable evidence for a bank decision and return an unmatched result when identity is ambiguous.

## Rollback or recovery

Keep scoring opt-in. Disable the optional caller or restore the previously verified bundle and policy together. Preserve failing model digests, fixture rows and target measurements for reproduction.

## Open questions

Resolved by owner: prefer a pure-Rust ONNX protobuf evaluator for the exported `TreeEnsembleRegressor` graph (zero C++ native runtime dependencies, identical macOS/Linux ARM64 builds, minimal Docker footprint) verified against Python ONNX Runtime within `<= 1e-5` and 100% label agreement; adopt the proposed advisory correlation policy (`failed_login_ratio >= 0.5` with minimum 5 finalized attempts, `block` when both network and bank groups flag, `step_up` when one flags, `allow` otherwise, recording missing optional signals explicitly).
