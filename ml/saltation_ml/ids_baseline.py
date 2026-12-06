"""Train and publish a versioned baseline from a materialized Silver export."""

import argparse
import ctypes
import hashlib
import json
import os
import sys
from collections.abc import Sequence
from datetime import datetime, timedelta
from pathlib import Path
from tempfile import TemporaryDirectory

from saltation_ml._ids_evaluation import evaluate, join_labels
from saltation_ml._ids_features import FEATURES, load_snapshot, matrix, split
from saltation_ml._ids_model import fit_export


def _publish(stage: Path, target: Path) -> None:
    """Atomically rename a complete directory without replacing even an empty target."""
    libc = ctypes.CDLL(None, use_errno=True)
    if sys.platform == "darwin":
        result = libc.renamex_np(os.fsencode(stage), os.fsencode(target), 4)  # RENAME_EXCL
    elif sys.platform.startswith("linux"):
        result = libc.renameat2(-100, os.fsencode(stage), -100, os.fsencode(target), 1)  # RENAME_NOREPLACE
    else:
        raise OSError("Atomic exclusive directory publication requires Linux or macOS")
    if result:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), target)


def _json_bytes(data: dict) -> bytes:
    return (json.dumps(data, sort_keys=True, indent=2, allow_nan=False) + "\n").encode()


def run_baseline(
    snapshot_dir: Path, labels: Path, split_cutoff: datetime, model_version: str,
    output_dir: Path, fixture_id: str | None = None, snapshot_id: int | None = None,
) -> Path:
    if not model_version.strip() or Path(model_version).name != model_version or model_version in {".", ".."}:
        raise ValueError("model version must be one path component")
    if (fixture_id is None) == (snapshot_id is None) or (fixture_id is not None and not fixture_id.strip()):
        raise ValueError("provide exactly one snapshot ID or non-empty fixture ID")
    if split_cutoff.utcoffset() != timedelta(0):
        raise ValueError("split cutoff must have an explicit UTC offset")
    target = output_dir / model_version
    if os.path.lexists(target):
        raise FileExistsError(target)
    table, files = load_snapshot(snapshot_dir)
    train, held = split(table, split_cutoff)
    train_targets, held_targets, label_digest = join_labels(labels, train, held)
    model, predictions, metadata = fit_export(matrix(train), train_targets, matrix(held))
    evaluation = evaluate(held, held_targets, predictions)
    evaluation.update(label_source=str(labels), label_sha256=label_digest)
    identity = {"fixture_id": fixture_id} if fixture_id is not None else {"snapshot_id": snapshot_id}
    evaluation.update(identity)
    report = _json_bytes(evaluation)
    manifest = {
        **metadata,
        **identity,
        "model_version": model_version,
        "table": "lake.silver.security_features_1m",
        "input_files": files,
        "label_source": str(labels),
        "label_sha256": label_digest,
        "split_cutoff": split_cutoff.isoformat(),
        "partition_counts": {"train": len(train), "held_out": len(held)},
        "feature_contract": {
            "version": 1,
            "features": list(FEATURES),
            "conversion": "Direct IEEE float32 cast without scaling",
            "null_policy": "Fill null durations with zero and append their pre-fill missing indicators",
            "required_non_null": [*FEATURES[:5], *FEATURES[7:10]],
            "reject_nonfinite_or_float32_overflow": True,
            "source_types": ["int64"] * 5 + ["float64"] * 3 + ["int64"] * 2,
        },
        "sha256": {
            "model.onnx": hashlib.sha256(model).hexdigest(),
            "evaluation.json": hashlib.sha256(report).hexdigest(),
        },
    }
    output_dir.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output_dir) as temporary:
        stage = Path(temporary) / "bundle"
        stage.mkdir()
        (stage / "model.onnx").write_bytes(model)
        (stage / "evaluation.json").write_bytes(report)
        (stage / "manifest.json").write_bytes(_json_bytes(manifest))
        _publish(stage, target)
    return target


def main(argv: Sequence[str]) -> None:
    parser = argparse.ArgumentParser(prog="saltation-ml ids-baseline")
    parser.add_argument("--snapshot-dir", type=Path, required=True)
    parser.add_argument("--labels", type=Path, required=True)
    parser.add_argument("--split-cutoff", type=datetime.fromisoformat, required=True)
    parser.add_argument("--model-version", required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    identity = parser.add_mutually_exclusive_group(required=True)
    identity.add_argument("--fixture-id")
    identity.add_argument("--snapshot-id", type=int)
    print(run_baseline(**vars(parser.parse_args(argv))))
