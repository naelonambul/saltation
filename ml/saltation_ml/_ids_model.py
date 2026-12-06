"""Train the offline IDS model and check the serialized model against sklearn."""

from importlib.metadata import version

import numpy as np
from onnx import numpy_helper
from onnxruntime import InferenceSession, SessionOptions
from skl2onnx import convert_sklearn
from skl2onnx.common.data_types import FloatTensorType
from sklearn.ensemble import IsolationForest

FEATURE_COUNT = 12
PARITY_TOLERANCE = 1e-5


def _row_values(output: np.ndarray, rows: int, name: str) -> np.ndarray:
    if output.shape not in ((rows,), (rows, 1)):
        raise ValueError(f"Expected one ONNX {name} per row, got shape {output.shape}")
    return output.reshape(rows)


def _check_parity(model, session, matrix):
    labels, scores = session.run(["label", "scores"], {"features": matrix})
    labels = _row_values(labels, len(matrix), "label")
    scores = _row_values(scores, len(matrix), "score")
    expected_scores = model.decision_function(matrix)
    if not np.isfinite(scores).all() or not np.isfinite(expected_scores).all():
        raise ValueError("IDS decision scores must be finite")
    max_error = float(np.max(np.abs(scores.astype(np.float64) - expected_scores)))
    if max_error > PARITY_TOLERANCE:
        raise ValueError(f"ONNX decision score error {max_error} exceeds {PARITY_TOLERANCE}")
    if not np.array_equal(labels, model.predict(matrix)):
        raise ValueError("ONNX signed labels disagree with sklearn predictions")
    if not np.array_equal(labels, np.where(scores < 0.0, -1, 1)):
        raise ValueError("ONNX signed labels disagree with the decision threshold")
    return labels, max_error


def fit_export(train_matrix: np.ndarray, held_matrix: np.ndarray) -> tuple[bytes, np.ndarray, dict]:
    """Return ONNX bytes, signed labels in held-out row order, and export metadata."""
    for name, matrix in (("training", train_matrix), ("held-out", held_matrix)):
        if matrix.ndim != 2 or matrix.shape[1] != FEATURE_COUNT or len(matrix) == 0:
            raise ValueError(f"Expected a nonempty {name} matrix with {FEATURE_COUNT} columns")
        if matrix.dtype != np.float32 or not np.isfinite(matrix).all():
            raise ValueError(f"Expected finite float32 {name} features")

    model = IsolationForest(
        n_estimators=100, max_samples="auto", contamination="auto", random_state=42, n_jobs=1
    ).fit(train_matrix)
    graph = convert_sklearn(
        model,
        name="saltation_ids",
        initial_types=[("features", FloatTensorType([None, FEATURE_COUNT]))],
        target_opset={"": 17, "ai.onnx.ml": 3},
    )
    if model.max_samples_ == 1:
        # sklearn defines normalized path depth as one for a singleton forest.
        # skl2onnx emits zero depth divided by zero; use zero depth plus one.
        zero_constants = {
            item.name for item in graph.graph.initializer if np.all(numpy_helper.to_array(item) == 0)
        }
        normalizer, = (
            node for node in graph.graph.node if node.op_type == "Div" and node.input[1] in zero_constants
        )
        one = numpy_helper.from_array(np.array([1.0], dtype=np.float32), name="singleton_depth")
        graph.graph.initializer.append(one)
        normalizer.op_type = "Add"
        normalizer.input[1] = one.name
    model_bytes = graph.SerializeToString(deterministic=True)
    options = SessionOptions()
    options.intra_op_num_threads = 1
    session = InferenceSession(model_bytes, sess_options=options, providers=["CPUExecutionProvider"])
    _, train_error = _check_parity(model, session, train_matrix)
    held_labels, held_error = _check_parity(model, session, held_matrix)

    def signatures(tensors):
        return [{"name": t.name, "type": t.type, "shape": t.shape} for t in tensors]

    metadata = {
        "inputs": signatures(session.get_inputs()),
        "outputs": signatures(session.get_outputs()),
        "score_output": "scores",
        "label_output": "label",
        "opsets": {entry.domain: entry.version for entry in graph.opset_import},
        "model_parameters": model.get_params(),
        "fitted_offset": float(model.offset_),
        "threshold": 0.0,
        "anomaly_direction": "score < threshold",
        "signed_labels": {"attack": -1, "normal": 1},
        "versions": {
            package: version(package)
            for package in ("pyarrow", "numpy", "scikit-learn", "skl2onnx", "onnx", "onnxruntime")
        },
        "parity": {
            "provider": "CPUExecutionProvider",
            "absolute_tolerance": PARITY_TOLERANCE,
            "relative_tolerance": 0.0,
            "max_absolute_error": max(train_error, held_error),
            "train_max_absolute_error": train_error,
            "held_max_absolute_error": held_error,
            "signed_labels_match": True,
            "threshold_labels_match": True,
        },
    }
    return model_bytes, held_labels, metadata
