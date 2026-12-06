import hashlib
import json
from pathlib import Path
from typing import NamedTuple

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from onnxruntime import InferenceSession, SessionOptions
from skl2onnx import convert_sklearn
from skl2onnx.common.data_types import FloatTensorType
from sklearn.ensemble import RandomForestClassifier

from saltation_ml.archive import publish
from saltation_ml.config import MlConfig

FEATURE_NAMES = ("channel_code", "event_type_code", "payload_len", "is_night_kst")
TABLE_NAME = "lake.ai_ready.bank_features"
LABEL_NAME = "label"
PARITY_TOLERANCE = 1e-4


ARROW_SCHEMA = pa.schema(
    [(name, pa.int64()) for name in FEATURE_NAMES[:2]]
    + [(name, pa.int32()) for name in (*FEATURE_NAMES[2:], LABEL_NAME)]
)
SPARK_SCHEMA = [
    {"name": field.name, "type": "bigint" if field.type == pa.int64() else "int"} for field in ARROW_SCHEMA
]


class VerifiedModel(NamedTuple):
    onnx: bytes
    max_abs_diff: float
    accuracy: float


def load_snapshot(directory: Path) -> tuple[dict, pa.Table]:
    manifest = json.loads((directory / "manifest.json").read_bytes())
    if not isinstance(manifest, dict) or set(manifest) != {
        "source_table",
        "snapshot_id",
        "row_count",
        "parts",
        "schema",
    }:
        raise ValueError("Invalid bank snapshot manifest")
    if (
        manifest["source_table"] != TABLE_NAME
        or manifest["schema"] != SPARK_SCHEMA
        or type(manifest["snapshot_id"]) is not int
        or not 0 < manifest["snapshot_id"] < 2**63
        or type(manifest["row_count"]) is not int
        or manifest["row_count"] <= 0
    ):
        raise ValueError("Invalid bank snapshot identity, count or schema")
    remaining = {path.name for path in directory.glob("*.parquet")}
    parts = manifest["parts"]
    if not isinstance(parts, list) or not parts:
        raise ValueError("Expected a nonempty list of Parquet parts")
    tables = []
    for part in parts:
        if not isinstance(part, dict) or set(part) != {"name", "sha256"}:
            raise ValueError("Invalid Parquet part record")
        name = part["name"]
        if not isinstance(name, str) or name not in remaining:
            raise ValueError("Missing, duplicate or invalid Parquet part")
        remaining.remove(name)
        path = directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"Invalid Parquet file: {name}")
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != part["sha256"]:
            raise ValueError(f"Parquet checksum mismatch: {name}")
        table = pq.read_table(pa.BufferReader(data))
        if table.schema.names != ARROW_SCHEMA.names or table.schema.types != ARROW_SCHEMA.types:
            raise ValueError(f"Parquet schema mismatch: {name}")
        tables.append(table)
    rows = pa.concat_tables(tables)
    if remaining or rows.num_rows != manifest["row_count"]:
        raise ValueError("Parquet inventory or row count mismatch")
    return manifest, rows


def train_and_verify(rows: pa.Table, seed: int) -> VerifiedModel:
    features = np.column_stack([rows[name].to_numpy() for name in FEATURE_NAMES]).astype(np.float32)
    labels = rows[LABEL_NAME].to_numpy()
    if not np.isfinite(features).all():
        raise ValueError("Smoke features must be finite and non-null")
    if not np.array_equal(np.unique(labels), [0, 1]):
        raise ValueError("Smoke training requires both binary labels, 0 and 1")
    labels = labels.astype(np.int64)
    order = np.lexsort((labels, *features.T))
    model = RandomForestClassifier(n_estimators=10, random_state=seed).fit(features[order], labels[order])
    onnx = convert_sklearn(
        model,
        name="saltation_smoke",
        initial_types=[("features", FloatTensorType([None, len(FEATURE_NAMES)]))],
        options={id(model): {"zipmap": False}},
    ).SerializeToString(deterministic=True)

    session_options = SessionOptions()
    session_options.intra_op_num_threads = 1
    session = InferenceSession(onnx, sess_options=session_options, providers=["CPUExecutionProvider"])
    expected = model.predict_proba(features)
    _, probabilities = session.run(None, {"features": features})
    if probabilities.shape != expected.shape:
        raise AssertionError("ONNX returned an unexpected probability shape")
    max_abs_diff = float(np.max(np.abs(expected - probabilities)))
    if not max_abs_diff < PARITY_TOLERANCE:
        raise AssertionError(f"ONNX probability max_abs_diff {max_abs_diff} exceeds the parity tolerance")
    return VerifiedModel(onnx, max_abs_diff, float(model.score(features, labels)))


def run_smoke(config: MlConfig) -> dict:
    manifest, rows = load_snapshot(config.snapshot_dir)
    model = train_and_verify(rows, config.seed)
    metadata = {
        "model_version": config.model_version,
        "input_manifest": manifest,
        "feature_names": FEATURE_NAMES,
        "seed": config.seed,
        "evaluation": "Pipeline verification against heuristic labels on the training rows",
        "accuracy": model.accuracy,
        "max_abs_diff": model.max_abs_diff,
        "model_sha256": hashlib.sha256(model.onnx).hexdigest(),
    }
    encoded = json.dumps(metadata, sort_keys=True, allow_nan=False).encode()
    summary = {
        "model_version": config.model_version,
        "model_key": f"{config.model_version}/model.onnx",
        "metadata_key": f"{config.model_version}/metadata.json",
        "metadata_sha256": hashlib.sha256(encoded).hexdigest(),
    }
    checksums = {"model.onnx": metadata["model_sha256"], "metadata.json": summary["metadata_sha256"]}
    publish(
        config,
        {
            "model.onnx": model.onnx,
            "metadata.json": encoded,
            "checksums.json": json.dumps(checksums, sort_keys=True).encode(),
        },
        summary,
    )
    return summary
