"""Evaluate binary IDS predictions against independent held-out window labels."""

import csv
import hashlib
import io
import json
import re
from datetime import datetime
from pathlib import Path

import numpy as np
import pyarrow as arrow

_KEYS = ("window_start", "sensor", "source_host")
_CLASSES = ("benign", "attack")
_CELLS = {
    (True, False): "ml_only", (False, True): "snort_only", (True, True): "both", (False, False): "neither",
}


def _unique_fields(pairs):
    result = {}
    for name, value in pairs:
        if name in result:
            raise ValueError(f"Duplicate label field: {name}")
        result[name] = value
    return result


def _records(path, data):
    text = data.decode("utf-8-sig")
    match path.suffix.lower():
        case ".csv":
            reader = csv.DictReader(io.StringIO(text, newline=""), strict=True)
            names = reader.fieldnames or []
            if len(names) != len(set(names)) or not {*_KEYS, "label"}.issubset(names):
                raise ValueError("Invalid label CSV header")
            yield from reader
        case ".json":
            rows = json.loads(text, object_pairs_hook=_unique_fields)
            if not isinstance(rows, list):
                raise ValueError("Expected a JSON array of label records")
            yield from rows
        case ".jsonl":
            for line in text.splitlines():
                if line.strip():
                    yield json.loads(line, object_pairs_hook=_unique_fields)
        case _:
            raise ValueError(f"Unsupported label format: {path.suffix}")


def _read_labels(path, data):
    labels = {}
    for row in _records(path, data):
        if not isinstance(row, dict) or None in row or not all(
            isinstance(row.get(field), str) for field in (*_KEYS, "label")
        ):
            raise ValueError("Expected window_start, sensor, source_host and label strings")
        timestamp = row["window_start"]
        if any(any(digit != "0" for digit in tail) for tail in re.findall(r"[.,]\d{6}(\d+)", timestamp)):
            raise ValueError("Label window_start exceeds microsecond precision")
        start = datetime.fromisoformat(timestamp)
        if start.utcoffset() is None or start.second or start.microsecond:
            raise ValueError("Label window_start must identify a timezone-aware minute boundary")
        key = (start, row["sensor"], row["source_host"])
        if row["label"] not in _CLASSES:
            raise ValueError(f"Unknown label for {key}: {row['label']!r}")
        if key in labels:
            raise ValueError(f"Duplicate label for {key}")
        labels[key] = row["label"]
    return labels


def _rate(numerator, denominator):
    return numerator / denominator if denominator else None


def join_labels(label_path: Path, train: arrow.Table, held: arrow.Table):
    data = label_path.read_bytes()
    labels = _read_labels(label_path, data)

    def targets(partition):
        joined = []
        for row in partition.select(_KEYS).to_pylist():
            key = tuple(row[field] for field in _KEYS)
            if key not in labels:
                raise ValueError(f"Missing label or duplicate window: {key}")
            joined.append(_CLASSES.index(labels.pop(key)))
        if set(joined) != {0, 1}:
            raise ValueError("Each partition requires both benign and attack windows")
        return np.array(joined, dtype=np.int64)

    training, testing = targets(train), targets(held)
    if labels:
        raise ValueError(f"Label outside snapshot: {next(iter(labels))}")
    return training, testing, hashlib.sha256(data).hexdigest()


def evaluate(held, targets, predictions):
    cross_tab = {truth: dict.fromkeys(_CELLS.values(), 0) for truth in _CLASSES}
    alerts = held["alert_count_1m"].to_pylist()
    for alert, truth, prediction in zip(alerts, targets, predictions, strict=True):
        cross_tab[_CLASSES[truth]][_CELLS[prediction == 1, alert > 0]] += 1

    support = {truth: sum(counts.values()) for truth, counts in cross_tab.items()}
    if not all(support.values()):
        raise ValueError("Evaluation requires both benign and attack windows")
    tp = cross_tab["attack"]["both"] + cross_tab["attack"]["ml_only"]
    fp = cross_tab["benign"]["both"] + cross_tab["benign"]["ml_only"]
    fn = support["attack"] - tp
    tn = support["benign"] - fp
    return {
        "support": support,
        "confusion": {"tp": tp, "fp": fp, "tn": tn, "fn": fn},
        "precision": _rate(tp, tp + fp),
        "recall": _rate(tp, tp + fn),
        "f1": _rate(2 * tp, 2 * tp + fp + fn),
        "benign_false_positive_rate": _rate(fp, fp + tn),
        "cross_tab": cross_tab,
        "overlap_totals": {
            cell: sum(counts[cell] for counts in cross_tab.values()) for cell in _CELLS.values()
        },
        "overlap_note": "The model uses Snort features, so these counts measure overlap.",
    }
