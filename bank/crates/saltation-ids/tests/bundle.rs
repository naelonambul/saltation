use saltation_ids::{Bundle, SecurityWindowInput};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[derive(Deserialize)]
struct Golden {
    model_sha256: String,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    raw: SecurityWindowInput,
    feature_bits: [u32; 12],
    onnx_probabilities: [f64; 2],
    onnx_label: i64,
    sklearn_probabilities: [f64; 2],
    sklearn_label: i64,
}

#[test]
fn frozen_python_parity() {
    for name in ["forest", "minimal"] {
        let dir = fixture(name);
        let bundle = Bundle::load(&dir).unwrap();
        let golden: Golden =
            serde_json::from_slice(&fs::read(dir.join("golden.json")).unwrap()).unwrap();
        assert!(!golden.rows.is_empty());
        assert_eq!(bundle.model_sha256(), golden.model_sha256);
        let inputs: Vec<_> = golden
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let features = row.raw.features().unwrap();
                assert_eq!(
                    features.map(f32::to_bits),
                    row.feature_bits,
                    "{name} row {i}"
                );
                features
            })
            .collect();
        let batch = bundle.score_batch(&inputs).unwrap();
        assert_eq!(batch.len(), inputs.len());
        let mut mode_maxima = std::collections::BTreeMap::new();
        for (i, row) in golden.rows.iter().enumerate() {
            let single = bundle.score(&inputs[i]).unwrap();
            for (mode, actual) in [("single", &single), ("batch", &batch[i])] {
                assert_eq!(actual.attack_probability, actual.probabilities[1]);
                let label = actual.label;
                assert!(matches!(label, 0 | 1));
                for (source, expected, expected_label) in [
                    ("onnx", row.onnx_probabilities, row.onnx_label),
                    ("sklearn", row.sklearn_probabilities, row.sklearn_label),
                ] {
                    for (score, expected) in actual
                        .probabilities
                        .map(f64::from)
                        .into_iter()
                        .zip(expected)
                    {
                        let error = (score - expected).abs();
                        let worst = mode_maxima.entry((mode, source)).or_insert((error, i));
                        if error > worst.0 {
                            *worst = (error, i);
                        }
                        assert!(
                            error <= 1e-5,
                            "{name} row {i} {mode} vs {source}: {score} vs {expected}"
                        );
                    }
                    assert_eq!(label, expected_label, "{name} row {i} {mode} vs {source}");
                }
            }
        }
        for ((mode, source), (error, row)) in mode_maxima {
            println!("{name} {mode} vs {source}: max_abs_error={error:e} row={row}");
        }
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn exact_probability_tie_is_benign() {
    let source = fixture("minimal");
    let dir = std::env::temp_dir().join(format!("saltation-ids-tie-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let _cleanup = Scratch(dir.clone());
    let model = fs::read(source.join("tie.onnx")).unwrap();
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(source.join("manifest.json")).unwrap()).unwrap();
    manifest["sha256"]["model.onnx"] = json!(hex::encode(Sha256::digest(&model)));
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("model.onnx"), model).unwrap();
    fs::copy(source.join("evaluation.json"), dir.join("evaluation.json")).unwrap();
    let bundle = Bundle::load(&dir).unwrap();
    let row = [0.0; 12];
    for score in [
        bundle.score(&row).unwrap(),
        bundle.score_batch(&[row]).unwrap()[0],
    ] {
        assert_eq!(score.probabilities, [0.5, 0.5]);
        assert_eq!(score.attack_probability, 0.5);
        assert_eq!(score.label, 0);
    }
}

#[test]
fn rejects_malformed_bundles() {
    let source = fixture("forest");
    let dir = std::env::temp_dir().join(format!(
        "saltation-ids-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let _cleanup = Scratch(dir.clone());
    for file in ["manifest.json", "model.onnx", "evaluation.json"] {
        fs::copy(source.join(file), dir.join(file)).unwrap();
    }
    Bundle::load(&dir).expect("valid copied bundle");
    let manifest_path = dir.join("manifest.json");
    let original: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    for (field, value) in [
        ("/feature_contract/version", json!(2)),
        (
            "/feature_contract/features/0",
            original["feature_contract"]["features"][1].clone(),
        ),
        ("/feature_contract/source_types/0", json!("float64")),
        ("/feature_contract/null_policy", json!("drop missing rows")),
        ("/model_type", json!("isolation_forest")),
        ("/classes/1", json!("benign")),
        ("/output_probability", json!("label")),
        ("/outputs/1/shape/1", json!(1)),
        ("/outputs/0/name", json!("unknown")),
        ("/inputs/0/name", json!("unknown")),
        ("/opsets/ai.onnx.ml", json!(999)),
        ("/sha256/model.onnx", json!("00".repeat(32))),
    ] {
        let mut manifest = original.clone();
        *manifest.pointer_mut(field).unwrap() = value;
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(Bundle::load(&dir).is_err(), "accepted mutation of {field}");
    }
    let model = fs::read(dir.join("model.onnx")).unwrap();
    // Change one byte in the frozen exporter encoding, preserving protobuf lengths.
    for (marker, replacement) in [
        (b"TreeEnsembleClassifier".as_slice(), b'X'),
        (b"classlabels_int64s\x40\x00\x40\x01", 2),
        (b"class_ids\x40\x00", 1),
        (b"post_transform\x22\x04NONE", b'X'),
    ] {
        let mut invalid_model = model.clone();
        let at = model
            .windows(marker.len())
            .rposition(|w| w == marker)
            .unwrap();
        invalid_model[at + marker.len() - 1] = replacement;
        let mut manifest = original.clone();
        manifest["sha256"]["model.onnx"] = json!(hex::encode(Sha256::digest(&invalid_model)));
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        fs::write(dir.join("model.onnx"), invalid_model).unwrap();
        assert!(
            Bundle::load(&dir).is_err(),
            "accepted mutation of {marker:?}"
        );
    }
    let invalid = [0xff];
    fs::write(dir.join("model.onnx"), invalid).unwrap();
    let mut manifest = original;
    manifest["sha256"]["model.onnx"] = json!(hex::encode(Sha256::digest(invalid)));
    fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(
        Bundle::load(&dir).is_err(),
        "accepted malformed model with matching digest"
    );
}

#[test]
fn rejects_invalid_features() {
    let golden: Golden =
        serde_json::from_slice(&fs::read(fixture("forest").join("golden.json")).unwrap()).unwrap();
    let base = &golden.rows[0].raw;
    for raw in [
        SecurityWindowInput {
            total_orig_bytes: -1,
            ..base.clone()
        },
        SecurityWindowInput {
            connection_count_1m: -1,
            ..base.clone()
        },
        SecurityWindowInput {
            mean_duration: Some(-f64::MIN_POSITIVE),
            ..base.clone()
        },
        SecurityWindowInput {
            max_duration: Some(-1.0),
            ..base.clone()
        },
        SecurityWindowInput {
            mean_duration: Some(f64::NAN),
            ..base.clone()
        },
        SecurityWindowInput {
            max_duration: Some(f64::MAX),
            ..base.clone()
        },
        SecurityWindowInput {
            mean_duration: Some(f64::INFINITY),
            ..base.clone()
        },
        SecurityWindowInput {
            failed_conn_ratio: 1.01,
            ..base.clone()
        },
        SecurityWindowInput {
            failed_conn_ratio: -0.1,
            ..base.clone()
        },
    ] {
        assert!(raw.features().is_err());
    }
}

#[test]
fn nullable_duration_columns_are_required() {
    let fixture: Value =
        serde_json::from_slice(&fs::read(fixture("forest").join("golden.json")).unwrap()).unwrap();
    for name in ["mean_duration", "max_duration"] {
        let mut raw = fixture["rows"][0]["raw"].clone();
        raw[name] = Value::Null;
        assert!(serde_json::from_value::<SecurityWindowInput>(raw.clone()).is_ok());
        raw.as_object_mut().unwrap().remove(name);
        assert!(serde_json::from_value::<SecurityWindowInput>(raw).is_err());
    }
}
