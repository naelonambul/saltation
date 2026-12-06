"""Regenerate Rust parity fixtures with python -m tests.generate_ids_fixtures from ml/."""

import hashlib
import json
from contextlib import chdir
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import numpy as np
import onnxruntime as ort
import pyarrow as pa
import pyarrow.parquet as pq
from skl2onnx import convert_sklearn
from sklearn.ensemble import IsolationForest

from saltation_ml._ids_features import FEATURES, matrix, split
from saltation_ml.ids_baseline import run_baseline
from tests.test_ids_baseline import MINUTE, START, row

FIXTURES = Path(__file__).resolve().parents[2] / "bank/crates/saltation-ids/tests/fixtures"


def generate(destination: Path, variant: str):
    count = {"forest": 24, "singleton": 1}[variant]
    train = [row(i, "train", [8 + i % 3, 2, 3, 50 + i, 11, 0.125, 1.5, 0.25, 0, 0]) for i in range(count)]
    held = [
        row(count, "ordinary", [9, 2, 3, 61, 11, 0.125, 1.5, 0.25, 0, 0]),
        row(count, "alert-only", [0, 0, 0, 0, 0, None, None, 0.0, 4, 2]),
        row(count, "missing-max", [100, 8, 7, 2**24 + 1, 2**24 + 3, -0.0, None, 1.0, 2, 1]),
        row(count, "missing-mean", [1, 1, 1, 2**53 + 1, 0, None, 0.0, 0.0, 0, 0]),
    ]
    table = pa.Table.from_pylist(train + held)
    cutoff = START + count * MINUTE
    _, partition = split(table, cutoff)
    inputs = matrix(partition)
    with TemporaryDirectory() as temporary:
        work = Path(temporary)
        pq.write_table(table, work / "rows.parquet")
        labels = work / "labels.json"
        labels.write_text(
            json.dumps(
                [
                    dict(
                        window_start=r["window_start"].isoformat(),
                        sensor=r["sensor"],
                        source_host=r["source_host"],
                        label="benign" if r["source_host"] == "ordinary" else "attack",
                    )
                    for r in held
                ]
            )
        )

        # Retain the actual estimator used by the production export.
        def capture(**kwargs):
            nonlocal estimator
            estimator = IsolationForest(**kwargs)
            return estimator

        estimator = None

        def convert(*args, **kwargs):
            graph = convert_sklearn(*args, **kwargs)
            graph.opset_import.sort(key=lambda entry: entry.domain)
            return graph

        with (
            chdir(work),
            patch("saltation_ml._ids_model.IsolationForest", side_effect=capture),
            patch("saltation_ml._ids_model.convert_sklearn", side_effect=convert),
        ):
            bundle = run_baseline(
                work, Path("labels.json"), cutoff, variant, work / "output", fixture_id=variant
            )
        output = destination / variant
        output.mkdir(parents=True, exist_ok=True)
        for name in ("model.onnx", "manifest.json", "evaluation.json"):
            (output / name).write_bytes((bundle / name).read_bytes())
    model = (output / "model.onnx").read_bytes()
    session = ort.InferenceSession(model, providers=["CPUExecutionProvider"])
    scores, labels = session.run(["scores", "label"], {"features": inputs})
    rows = []
    for r, bits, score, label, sk_score, sk_label in zip(
        partition.to_pylist(),
        inputs.view(np.uint32),
        scores.ravel(),
        labels.ravel(),
        estimator.decision_function(inputs),
        estimator.predict(inputs),
        strict=True,
    ):
        rows.append(
            dict(
                source_host=r["source_host"],
                window_start=r["window_start"].isoformat(),
                sensor=r["sensor"],
                raw={k: r[k] for k in FEATURES[:10]},
                feature_bits=bits.tolist(),
                onnx_score=float(score),
                onnx_label=int(label),
                sklearn_score=float(sk_score),
                sklearn_label=int(sk_label),
            )
        )
    (output / "golden.json").write_bytes(
        encode(dict(schema_version=1, model_sha256=hashlib.sha256(model).hexdigest(), rows=rows))
    )


def encode(value):
    return (json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()


if __name__ == "__main__":
    for variant in ("forest", "singleton"):
        generate(FIXTURES, variant)
