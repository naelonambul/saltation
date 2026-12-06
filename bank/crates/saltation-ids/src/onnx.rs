//! Bounded loading and CPU scoring for a trusted local random forest bundle.
use crate::{features::FEATURES, onnx_graph::Graph};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

pub const MAX_BATCH_ROWS: usize = 4096;
const MAX_MODEL_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    pub probabilities: [f32; 2],
    pub attack_probability: f32,
    pub label: i64,
}

pub struct Bundle {
    graph: Graph,
    digest: String,
    version: String,
}

fn read_file(dir: &Path, name: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(dir.join(name))
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() > limit {
        return Err(format!("{name} exceeds size limit"));
    }
    Ok(bytes)
}

fn validate_manifest(m: &Value) -> Result<(&str, &str), String> {
    let Some(label @ ("output_label" | "label")) = m["output_label"].as_str() else {
        return Err("unsupported manifest output_label".into());
    };
    let Some(probability @ ("output_probability" | "probabilities")) =
        m["output_probability"].as_str()
    else {
        return Err("unsupported manifest output_probability".into());
    };
    let contract = json!({
        "version":1, "features":FEATURES,
        "conversion":"Direct IEEE float32 cast without scaling",
        "null_policy":"Fill null durations with zero and append their pre-fill missing indicators",
        "required_non_null":FEATURES[..5].iter().chain(&FEATURES[7..10]).collect::<Vec<_>>(),
        "reject_nonfinite_or_float32_overflow":true,
        "source_types":["int64","int64","int64","int64","int64","float64","float64","float64","int64","int64"]
    });
    for (key, expected) in [
        ("feature_contract", contract),
        ("opsets", json!({"":17,"ai.onnx.ml":1})),
        (
            "inputs",
            json!([{"name":"features","type":"tensor(float)","shape":[null,12]}]),
        ),
        (
            "outputs",
            json!([{"name":label,"type":"tensor(int64)","shape":[null]},{"name":probability,"type":"tensor(float)","shape":[null,2]}]),
        ),
        ("model_type", json!("random_forest_classifier")),
        ("classes", json!({"0":"benign","1":"attack"})),
    ] {
        if m[key] != expected {
            return Err(format!("unsupported manifest {key}"));
        }
    }
    Ok((label, probability))
}

impl Bundle {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self, String> {
        let dir = dir.as_ref();
        let manifest: Value =
            serde_json::from_slice(&read_file(dir, "manifest.json", 1024 * 1024)?)
                .map_err(|e| format!("invalid manifest: {e}"))?;
        let (label, probability) = validate_manifest(&manifest)?;
        let version = manifest["model_version"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("missing model_version")?
            .to_owned();
        let bytes = read_file(dir, "model.onnx", MAX_MODEL_BYTES)?;
        let digest = hex::encode(Sha256::digest(&bytes));
        if manifest["sha256"]["model.onnx"].as_str() != Some(&digest) {
            return Err("model.onnx SHA-256 mismatch".into());
        }
        Ok(Self {
            graph: Graph::decode(&bytes, label, probability)?,
            version,
            digest,
        })
    }

    pub fn model_version(&self) -> &str {
        &self.version
    }
    pub fn model_sha256(&self) -> &str {
        &self.digest
    }

    pub fn score(&self, row: &[f32; 12]) -> Result<Score, String> {
        if row.iter().any(|x| !x.is_finite()) {
            return Err("nonfinite input feature".into());
        }
        let attack_probability = self.graph.attack_probability(row);
        if !(0.0..=1.0).contains(&attack_probability) {
            return Err("classifier returned invalid attack probability".into());
        }
        if !(0.0..=1.0).contains(&attack_probability) {
            return Err("classifier probability outside [0, 1]".into());
        }
        Ok(Score {
            label: i64::from(attack_probability > 0.5),
            probabilities: [1.0 - attack_probability, attack_probability],
            attack_probability,
        })
    }
    pub fn score_batch(&self, rows: &[[f32; 12]]) -> Result<Vec<Score>, String> {
        if rows.len() > MAX_BATCH_ROWS {
            return Err("batch exceeds row limit".into());
        }
        rows.iter().map(|r| self.score(r)).collect()
    }
}
