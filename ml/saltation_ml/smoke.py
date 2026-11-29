import hashlib
import json
from typing import NamedTuple
from urllib.error import HTTPError

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from onnxruntime import InferenceSession, SessionOptions
from pyiceberg.catalog import load_catalog
from pyiceberg.io.pyarrow import PyArrowFileIO
from skl2onnx import convert_sklearn
from skl2onnx.common.data_types import FloatTensorType
from sklearn.ensemble import RandomForestClassifier

from saltation_ml.archive import S3Archive, get_object
from saltation_ml.config import MlConfig

FEATURE_NAMES = ("channel_code", "event_type_code", "payload_len", "is_night_kst")
TABLE_NAME = "ai_ready.smoke_features"
LABEL_NAME = "label"
PARITY_TOLERANCE = 1e-4


def _reject_json_constant(value: str) -> None:
    raise ValueError(f"Invalid JSON constant: {value}")


class VerifiedModel(NamedTuple):
    onnx: bytes
    max_abs_diff: float
    accuracy: float


def load_snapshot(config: MlConfig) -> tuple[int, pa.Table]:
    s3_properties = {
        "py-io-impl": "pyiceberg.io.pyarrow.PyArrowFileIO",
        "s3.endpoint": config.s3_endpoint,
        "s3.access-key-id": config.s3_access_key,
        "s3.secret-access-key": config.s3_secret_key,
        "s3.region": config.s3_region,
        "s3.path-style-access": "true",
    }
    catalog = load_catalog(
        "saltation",
        type="rest",
        uri=f"{config.lakekeeper_url.rstrip('/')}/catalog",
        warehouse=config.warehouse,
        **s3_properties,
    )
    table = catalog.load_table(TABLE_NAME)
    table.io = PyArrowFileIO(s3_properties)
    snapshot_id = config.snapshot_id
    if snapshot_id is None:
        snapshot = table.current_snapshot()
        if snapshot is None:
            raise ValueError(f"{TABLE_NAME} has no current snapshot")
        snapshot_id = snapshot.snapshot_id
    snapshot_id = int(snapshot_id)
    return snapshot_id, table.scan(snapshot_id=snapshot_id).to_arrow()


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
    snapshot_id, rows = load_snapshot(config)
    model = train_and_verify(rows, config.seed)
    sink = pa.BufferOutputStream()
    pq.write_table(rows, sink)
    parquet = sink.getvalue().to_pybytes()

    snapshot_prefix = f"archives/ai_ready/{snapshot_id}"
    snapshot_archive_key = f"{snapshot_prefix}/smoke_features.parquet"
    model_prefix = f"models/{config.model_version}"
    model_key = f"{model_prefix}/model.onnx"
    metadata_key = f"{model_prefix}/metadata.json"
    manifest = {
        "snapshot_id": snapshot_id,
        "row_count": rows.num_rows,
        "parquet_sha256": hashlib.sha256(parquet).hexdigest(),
        "feature_names": FEATURE_NAMES,
    }
    model_sha256 = hashlib.sha256(model.onnx).hexdigest()
    metadata = {
        "model_version": config.model_version,
        "ai_ready_snapshot_id": snapshot_id,
        "snapshot_archive_key": snapshot_archive_key,
        "feature_names": FEATURE_NAMES,
        "model_sha256": model_sha256,
        "sha256": model_sha256,
        "max_abs_diff": model.max_abs_diff,
        "row_count": rows.num_rows,
        "accuracy": model.accuracy,
    }
    summary = {**metadata, "model_key": model_key, "metadata_key": metadata_key}

    expected_metadata_json = json.dumps(metadata, sort_keys=True, allow_nan=False)

    def verify_published_metadata(raw: bytes) -> None:
        try:
            existing = json.loads(raw, parse_constant=_reject_json_constant)
        except (ValueError, RecursionError) as error:
            raise RuntimeError(
                f"Invalid published metadata for model version {config.model_version}"
            ) from error
        if (
            not isinstance(existing, dict)
            or json.dumps(existing, sort_keys=True, allow_nan=False) != expected_metadata_json
        ):
            raise RuntimeError(
                f"Model version {config.model_version} is already published with different metadata"
            )

    published = get_object(config, metadata_key)
    if published is not None:
        verify_published_metadata(published)
        existing_model = get_object(config, model_key)
        if existing_model is None or hashlib.sha256(existing_model).hexdigest() != model_sha256:
            raise RuntimeError(f"Model version {config.model_version} has missing or mismatched model bytes")

    archive = S3Archive(config)
    archive.put(snapshot_archive_key, parquet, "application/vnd.apache.parquet")
    archive.put_json(f"{snapshot_prefix}/manifest.json", manifest)
    if published is None:
        try:
            archive.put(model_key, model.onnx, "application/octet-stream", if_none_match=True)
        except HTTPError as error:
            if error.code not in {409, 412}:
                raise
            existing_model = get_object(config, model_key)
            if existing_model is None or hashlib.sha256(existing_model).hexdigest() != model_sha256:
                raise RuntimeError(
                    f"Model version {config.model_version} was concurrently published with different bytes"
                ) from error
        try:
            archive.put_json(metadata_key, metadata, if_none_match=True)
        except HTTPError as error:
            if error.code not in {409, 412}:
                raise
            existing_meta = get_object(config, metadata_key)
            if existing_meta is None:
                raise RuntimeError(
                    f"Model version {config.model_version} metadata conflict could not be verified"
                ) from error
            verify_published_metadata(existing_meta)
    archive.put_json("models/latest.json", summary)
    return summary
