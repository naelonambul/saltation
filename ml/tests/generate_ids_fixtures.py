"""Regenerate Rust parity fixtures with python -m tests.generate_ids_fixtures from ml/."""

import hashlib
import json
from contextlib import chdir
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import numpy as np
import onnx
import onnxruntime as ort
import pyarrow as pa
import pyarrow.parquet as pq
from skl2onnx import convert_sklearn
from sklearn.ensemble import RandomForestClassifier

from saltation_ml._ids_features import FEATURES, matrix, split
from saltation_ml.ids_baseline import run_baseline
from tests.test_ids_baseline import MINUTE, START, row

FIXTURES = Path(__file__).resolve().parents[2] / "bank/crates/saltation-ids/tests/fixtures"


def generate(destination: Path, variant: str):
    count = {"forest": 24, "minimal": 2}[variant]
    train = []
    for i in range(count):
        attack = i % 2
        values = [80 * attack + 8 + i % 3, 2, 3, 50 + i, 11, 0.125, 1.5, 0.25, 0, 0]
        train.append(row(i, "train-attack" if attack else "train-benign", values))
    held = [
        row(count, "ordinary", [9, 2, 3, 61, 11, 0.125, 1.5, 0.25, 0, 0]),
        row(count, "alert-only", [0, 0, 0, 0, 0, None, None, 0.0, 4, 2]),
        row(count, "missing-max", [100, 8, 7, 2**24 + 1, 2**24 + 3, -0.0, None, 1.0, 2, 1]),
        row(count, "missing-mean", [1, 1, 1, 2**53 + 1, 0, None, 0.0, 0.0, 0, 0]),
    ]
    table = pa.Table.from_pylist(train + held)
    cutoff = START + count * MINUTE
    training, testing = split(table, cutoff)
    partition = pa.concat_tables([training, testing])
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
                        label="benign" if r["source_host"] in ("ordinary", "train-benign") else "attack",
                    )
                    for r in train + held
                ]
            )
        )

        # Retain the actual estimator used by the production export.
        def capture(**kwargs):
            nonlocal estimator
            estimator = RandomForestClassifier(**kwargs)
            return estimator

        estimator = None

        def convert(*args, **kwargs):
            graph = convert_sklearn(*args, **kwargs)
            graph.opset_import.sort(key=lambda entry: entry.domain)
            return graph

        with (
            chdir(work),
            patch("saltation_ml._ids_model.RandomForestClassifier", side_effect=capture),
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
    manifest = json.loads((output / "manifest.json").read_bytes())
    outputs = [manifest["output_label"], manifest["output_probability"]]
    labels, probabilities = session.run(outputs, {"features": inputs})
    rows = []
    for r, bits, score, label, sk_score, sk_label in zip(
        partition.to_pylist(),
        inputs.view(np.uint32),
        probabilities,
        labels.ravel(),
        estimator.predict_proba(inputs),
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
                onnx_probabilities=score.tolist(),
                onnx_label=int(label),
                sklearn_probabilities=sk_score.tolist(),
                sklearn_label=int(sk_label),
            )
        )
    (output / "golden.json").write_bytes(
        encode(dict(schema_version=1, model_sha256=hashlib.sha256(model).hexdigest(), rows=rows))
    )

    if variant == "minimal":
        # 64 binary-exact leaf contributions give an exact tie for every input.
        graph = onnx.load_from_string(model)
        attrs = {attr.name: attr for attr in graph.graph.node[0].attribute}
        weights = attrs["class_weights"].floats
        for index, tree in enumerate(attrs["class_treeids"].ints):
            weights[index] = 1 / 128 if tree < 64 else 0
        tied = graph.SerializeToString(deterministic=True)
        tie_session = ort.InferenceSession(tied, providers=["CPUExecutionProvider"])
        labels, probabilities = tie_session.run(outputs, {"features": inputs})
        assert (labels == 0).all() and (probabilities == 0.5).all()
        (output / "tie.onnx").write_bytes(tied)


def encode(value):
    return (json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()


if __name__ == "__main__":
    for variant in ("forest", "minimal"):
        generate(FIXTURES, variant)
