//! Bounded loading and CPU scoring for a trusted local Milestone 3A bundle.
use crate::{features::FEATURES, onnx_graph::Graph};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

pub const MAX_BATCH_ROWS: usize = 4096;
const MAX_MODEL_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    pub score: f32,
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

fn validate_manifest(m: &Value) -> Result<(), String> {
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
        ("opsets", json!({"":17,"ai.onnx.ml":3})),
        (
            "inputs",
            json!([{"name":"features","type":"tensor(float)","shape":[null,12]}]),
        ),
        (
            "outputs",
            json!([{"name":"label","type":"tensor(int64)","shape":[null,1]},{"name":"scores","type":"tensor(float)","shape":[null,1]}]),
        ),
        ("score_output", json!("scores")),
        ("label_output", json!("label")),
        ("anomaly_direction", json!("score < threshold")),
        ("signed_labels", json!({"normal":1,"attack":-1})),
    ] {
        if m[key] != expected {
            return Err(format!("unsupported manifest {key}"));
        }
    }
    if m["threshold"].as_f64() != Some(0.0) {
        return Err("invalid manifest threshold".into());
    }
    Ok(())
}

impl Bundle {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self, String> {
        let dir = dir.as_ref();
        let manifest: Value =
            serde_json::from_slice(&read_file(dir, "manifest.json", 1024 * 1024)?)
                .map_err(|e| format!("invalid manifest: {e}"))?;
        validate_manifest(&manifest)?;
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
            graph: Graph::decode(&bytes)?,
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
        let (score, label) = self.graph.score(row)?;
        if !score.is_finite() || label != if score < 0.0 { -1 } else { 1 } {
            return Err("invalid model score or signed label".into());
        }
        Ok(Score { score, label })
    }
    pub fn score_batch(&self, rows: &[[f32; 12]]) -> Result<Vec<Score>, String> {
        if rows.len() > MAX_BATCH_ROWS {
            return Err("batch exceeds row limit".into());
        }
        rows.iter().map(|r| self.score(r)).collect()
    }
}
