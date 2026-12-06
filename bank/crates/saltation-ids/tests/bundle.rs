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
    onnx_score: f64,
    onnx_label: i64,
    sklearn_score: f64,
    sklearn_label: i64,
}

#[test]
fn frozen_python_parity() {
    for name in ["forest", "singleton"] {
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
        let mut saw_zero = false;
        for (i, row) in golden.rows.iter().enumerate() {
            let single = bundle.score(&inputs[i]).unwrap();
            for (mode, actual) in [("single", &single), ("batch", &batch[i])] {
                let score = f64::from(actual.score);
                let label = actual.label;
                assert_eq!(label, if score < 0.0 { -1 } else { 1 });
                for (source, expected, expected_label) in [
                    ("onnx", row.onnx_score, row.onnx_label),
                    ("sklearn", row.sklearn_score, row.sklearn_label),
                ] {
                    let error = (score - expected).abs();
                    let worst = mode_maxima.entry((mode, source)).or_insert((error, i));
                    if error > worst.0 {
                        *worst = (error, i);
                    }
                    assert!(
                        error <= 1e-5,
                        "{name} row {i} {mode} vs {source}: {score} vs {expected}"
                    );
                    assert_eq!(label, expected_label, "{name} row {i} {mode} vs {source}");
                }
                if name == "singleton" && row.onnx_score == 0.0 {
                    assert_eq!(score, 0.0);
                    saw_zero = true;
                }
            }
        }
        for ((mode, source), (error, row)) in mode_maxima {
            println!("{name} {mode} vs {source}: max_abs_error={error:e} row={row}");
        }
        assert!(
            name != "singleton" || saw_zero,
            "missing exact-zero reference"
        );
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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
        ("/threshold", json!(0.5)),
        ("/signed_labels/attack", json!(1)),
        ("/inputs/0/name", json!("unknown")),
        ("/opsets/ai.onnx.ml", json!(999)),
        ("/sha256/model.onnx", json!("00".repeat(32))),
    ] {
        let mut manifest = original.clone();
        *manifest.pointer_mut(field).unwrap() = value;
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(Bundle::load(&dir).is_err(), "accepted mutation of {field}");
    }
    let mut unknown = fs::read(dir.join("model.onnx")).unwrap();
    let op = b"TreeEnsembleRegressor";
    let at = unknown.windows(op.len()).rposition(|w| w == op).unwrap();
    unknown[at] = b'X';
    let mut patched = original.clone();
    patched["sha256"]["model.onnx"] = json!(hex::encode(Sha256::digest(&unknown)));
    fs::write(&manifest_path, serde_json::to_vec(&patched).unwrap()).unwrap();
    fs::write(dir.join("model.onnx"), unknown).unwrap();
    assert!(Bundle::load(&dir).is_err(), "accepted unknown operator");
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
