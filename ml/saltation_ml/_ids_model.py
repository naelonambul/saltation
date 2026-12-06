"""Train the offline IDS model and check the serialized model against sklearn."""

from importlib.metadata import version

import numpy as np
from onnxruntime import InferenceSession, SessionOptions
from skl2onnx import convert_sklearn
from skl2onnx.common.data_types import FloatTensorType
from sklearn.ensemble import RandomForestClassifier

FEATURE_COUNT = 12
PARITY_TOLERANCE = 1e-5


def _check_parity(model, session, matrix):
    labels, probabilities = session.run(None, {"features": matrix})
    if labels.dtype != np.int64 or labels.shape != (len(matrix),):
        raise ValueError("Invalid ONNX label tensor")
    if probabilities.dtype != np.float32 or probabilities.shape != (len(matrix), 2):
        raise ValueError("Invalid ONNX probability tensor")
    if not ((probabilities >= 0) & (probabilities <= 1)).all():
        raise ValueError("Invalid ONNX probability value")
    error = float(np.max(np.abs(probabilities - model.predict_proba(matrix))))
    if error > PARITY_TOLERANCE:
        raise ValueError(f"ONNX probability error {error} exceeds {PARITY_TOLERANCE}")
    if not np.array_equal(labels, model.predict(matrix)):
        raise ValueError("ONNX labels disagree with sklearn")
    if not np.array_equal(labels, probabilities.argmax(axis=1)):
        raise ValueError("ONNX labels disagree with first-maximum probability")
    return labels, error


def fit_export(
    train_matrix: np.ndarray, train_targets: np.ndarray, held_matrix: np.ndarray,
) -> tuple[bytes, np.ndarray, dict]:
    """Return ONNX bytes, binary labels in held-out row order, and export metadata."""
    for name, matrix in (("training", train_matrix), ("held-out", held_matrix)):
        if matrix.ndim != 2 or matrix.shape[1] != FEATURE_COUNT or len(matrix) == 0:
            raise ValueError(f"Expected a nonempty {name} matrix with {FEATURE_COUNT} columns")
        if matrix.dtype != np.float32 or not np.isfinite(matrix).all():
            raise ValueError(f"Expected finite float32 {name} features")

    if not np.array_equal(np.unique(train_targets), [0, 1]):
        raise ValueError("Training requires both binary classes")
    model = RandomForestClassifier(n_estimators=100, random_state=42, n_jobs=1)
    model.fit(train_matrix, train_targets)
    graph = convert_sklearn(
        model,
        name="saltation_ids",
        options={id(model): {"zipmap": False}},
        initial_types=[("features", FloatTensorType([None, FEATURE_COUNT]))],
        target_opset={"": 17, "ai.onnx.ml": 3},
    )
    model_bytes = graph.SerializeToString(deterministic=True)
    options = SessionOptions()
    options.intra_op_num_threads = 1
    session = InferenceSession(model_bytes, sess_options=options, providers=["CPUExecutionProvider"])
    outputs = session.get_outputs()
    label, probability = outputs
    if label.name not in {"label", "output_label"} or probability.name not in {
        "probabilities", "output_probability",
    }:
        raise ValueError(f"Unexpected ONNX output names: {label.name}, {probability.name}")
    _, train_error = _check_parity(model, session, train_matrix)
    held_labels, held_error = _check_parity(model, session, held_matrix)

    def signatures(tensors):
        return [{"name": t.name, "type": t.type, "shape": t.shape} for t in tensors]

    metadata = {
        "inputs": signatures(session.get_inputs()),
        "outputs": signatures(outputs),
        "model_type": "random_forest_classifier",
        "classes": {"0": "benign", "1": "attack"},
        "output_probability": probability.name,
        "output_label": label.name,
        "opsets": {entry.domain: entry.version for entry in graph.opset_import},
        "model_parameters": model.get_params(),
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
            "labels_match": True,
            "argmax_labels_match": True,
        },
    }
    return model_bytes, held_labels, metadata
