# Implementation Plan

## Summary

Milestone 3A trains an offline Isolation Forest on a frozen export of `lake.silver.security_features_1m` and delivers a verified ONNX bundle for Milestone 3B. The cutoff represents simulated feature availability in Silver. Rust inference, streaming, the application-auth join for `failed_login_ratio`, and FDS–IDS correlation belong to 3B.

## Files and components that change

Proposed implementation scope is `ml/**`. Add the baseline in `ml/saltation_ml/ids_baseline.py` and dispatch an explicit `ids-baseline` command in `cli.py` before smoke configuration requests RustFS credentials. Preserve existing smoke arguments, configuration and archive behavior. Add focused coverage under `ml/tests/`. Use the existing PyArrow, NumPy, scikit-learn, skl2onnx and ONNX Runtime dependencies within the ML environment and retain every forbidden import in the import-linter contract.

## Order of work

1. Accept a local snapshot directory, independent window-label file, explicit UTC split cutoff, model version and local output directory. Load the exact Parquet files of one materialized snapshot into an Arrow table. A test fixture can supply the same schema. A raw Iceberg data directory can contain stale or deleted rows and is unsuitable as an export. Record the supplied Iceberg snapshot ID for real exports and an explicit fixture identifier for fixtures.
2. Require non-null string keys `sensor` and `source_host` and UTC timestamps at Silver microsecond precision for `window_start`, `window_end`, `max_observed_time` and `feature_ready_time`. Validate minute boundaries and Silver's identity `feature_ready_time = max(window_end, max_observed_time)`. Reject duplicate window keys. Train on every row with `feature_ready_time <= split_cutoff` and evaluate only rows strictly beyond it. Require both partitions and sort each ascending by `(window_start, sensor, source_host)` before vectorization.
3. Define feature contract v1 by the following tensor positions. Select by column name regardless of physical order. Cast each value directly to IEEE float32, with no learned scaling. Reject unexpected types, nonfinite inputs, overflow and nulls outside the two duration fields.

   | Positions (zero-based) | Silver columns in tensor order | Silver type and null handling |
   |---|---|---|
   | 0–4 | connection_count_1m, distinct_dst_ips, distinct_dst_ports, total_orig_bytes, total_resp_bytes | BIGINT (Arrow int64), required values |
   | 5–6 | mean_duration, max_duration | DOUBLE (float64), replace each null with 0 |
   | 7 | failed_conn_ratio | DOUBLE, required value |
   | 8–9 | alert_count_1m, distinct_sid_count | BIGINT, required values |
   | 10–11 | mean_duration_missing, max_duration_missing | Derived before filling, 1 for null and 0 otherwise |

4. Fit `IsolationForest(n_estimators=100, max_samples="auto", contamination="auto", random_state=42, n_jobs=1)` on the training matrix alone. Freeze the fitted offset and use the sklearn decision function with attack predicted for scores strictly below zero. Export via skl2onnx with input `features` of shape `[N,12]`. Reload the serialized bytes with the CPU execution provider. Identify decision score and signed label outputs by name and validate one value per input row before flattening singleton dimensions. Across train and held-out rows require finite scores, maximum absolute error at most 1e-5 (no relative allowance), and exact agreement with sklearn predict (+1 normal, -1 anomaly). Require thresholding ONNX scores to reproduce those labels, including at zero. Fail publication on any mismatch.
5. After scoring, join independent scenario or analyst labels to held-out keys one-to-one. Require complete coverage and both benign and attack windows. Reject duplicate, conflicting or unknown labels. Record label source and digest. Count TP, FP, TN and FN with attack positive, then report precision, recall, F1 and benign false-positive rate with class supports and JSON null for undefined rates. Cross-tabulate ML anomaly versus Snort presence (alert_count_1m > 0) by truth class, including zero cells. Report ML-only, Snort-only, both and neither counts. The model already consumes Snort features, so agreement measures overlap and cannot establish independent corroboration.
6. Stage model.onnx, evaluation.json and manifest.json together. Record contract version, ordered inputs, conversions, null rules, named tensor signatures, opsets, decision threshold and direction, fitted offset, model parameters, library versions, parity tolerance and observed maximum error. Bind model and report by SHA-256. Include table and snapshot identity, sorted relative input paths and hashes, cutoff and partition counts. Publish a complete new version directory atomically on the same filesystem. Reject a conflicting existing version.

## Expected byproducts and cleanup

| Resource | Owner | Retention | Cleanup trigger | Deletion risk |
|---|---|---|---|---|
| Snapshot export and label file | Input provider | Through reproduction and owner review | Provider decision | Loss of evaluation evidence |
| Local test fixtures and staging | Test or training run | Until exit | Remove only run-owned temporary paths | Concurrent runs may share the parent |
| Versioned bundle | Model owner | Through downstream use | Owner retires version | Consumers may pin its digest |

## Tests and proof

Exercise the credential-free CLI on shuffled, multi-file Parquet. Check hand-built vectors for alert-only windows, genuine zero durations and counts above float32 exact-integer range. Cover malformed schemas, duplicate keys, nonfinite values and empty splits. Include a row ready exactly at cutoff and an earlier-starting window ready afterward. Change only held-out values and labels and verify the fitted model and training predictions stay fixed. Reorder files and verify identical sorted matrices and predictions.

Reload the bundle using only its manifest and ONNX Runtime. Check single-row and batch parity, anomaly sign and the zero-score boundary. Use hand-counted label/flag combinations to verify confusion and fusion totals, including attacks without alerts and benign windows with alerts. Reject incomplete labels and verify a failed parity check leaves no published version. Run ML pytest including existing smoke tests, Ruff and import-linter. Obtain independent review of the split, labeling, parity oracle and consumer contract before implementation acceptance.

## Risks and mitigations

Float32 rounds large byte totals. Record the conversion in v1 and test it across consumers. Converter score semantics or opset support can vary by version. Pin the tested export domains in metadata and use sklearn outputs as the reference. Keep fixture metrics identified as fixture results.

## Rollback or recovery

Discard failed run-owned staging and rerun from the recorded export and label digests. Consumers can select the preceding verified version while the owner investigates a failed release.

## Open questions

Resolved by owner: Classic Silver exports are the default input path for the IDS baseline; initial verification pairs reproducible isolated scenario fixtures with live OCI Silver snapshot schema checks; and for this personal portfolio baseline, evaluation metrics are recorded transparently in `evaluation.json` for iterative tuning rather than gated by a hard promotion cutoff.
