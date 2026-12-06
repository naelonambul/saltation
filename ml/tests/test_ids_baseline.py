import csv
import hashlib
import json
from datetime import UTC, datetime, timedelta

import numpy as np
import onnxruntime as ort
import pyarrow as pa
import pyarrow.parquet as pq
import pytest
from sklearn.ensemble import RandomForestClassifier

from saltation_ml import _ids_evaluation as evaluation
from saltation_ml import _ids_features as features
from saltation_ml import _ids_model as model
from saltation_ml.cli import main

START = datetime(2026, 1, 1, tzinfo=UTC)
MINUTE = timedelta(minutes=1)
CUTOFF = START + 3 * MINUTE
NAMES = (
    "connection_count_1m",
    "distinct_dst_ips",
    "distinct_dst_ports",
    "total_orig_bytes",
    "total_resp_bytes",
    "mean_duration",
    "max_duration",
    "failed_conn_ratio",
    "alert_count_1m",
    "distinct_sid_count",
)
KEY = ("window_start", "sensor", "source_host")


def row(minute, host, values, *, sensor="s", observed=None):
    start = START + minute * MINUTE
    end = start + MINUTE
    observed = observed or start
    return dict(
        sensor=sensor,
        source_host=host,
        window_start=start,
        window_end=end,
        max_observed_time=observed,
        feature_ready_time=max(end, observed),
    ) | dict(zip(NAMES, values, strict=True))


@pytest.fixture
def table():
    normal = [8, 2, 3, 16777217, 11, 0.0, 1.5, 0.25, 0, 0]
    alert = [0, 0, 0, 0, 0, None, None, 0.0, 4, 2]
    late = CUTOFF + timedelta(microseconds=1)
    return pa.Table.from_pylist(
        [
            row(3, "benign", normal),
            row(2, "b", normal, sensor="z"),
            row(2, "b", alert),
            row(0, "attack", alert, observed=late),
            row(2, "a", normal),
        ]
    )


def write_parts(directory, table):
    directory.mkdir()
    for offset, name in enumerate(("a.parquet", "b.parquet")):
        pq.write_table(table.take(list(range(offset, len(table), 2))), directory / name)


def model_outputs(blob, inputs):
    session = ort.InferenceSession(blob, providers=["CPUExecutionProvider"])
    (signature,) = session.get_inputs()
    assert signature.name == "features"
    assert signature.type == "tensor(float)"
    assert len(signature.shape) == 2 and signature.shape[1] == 12
    (label,) = [out.name for out in session.get_outputs() if out.type == "tensor(int64)"]
    (score,) = [out.name for out in session.get_outputs() if out.type == "tensor(float)"]
    result = session.run([label, score], {"features": inputs})
    assert result[0].shape == (len(inputs),)
    assert result[1].shape == (len(inputs), 2)
    return result


def test_sorted_partitions_and_contract(tmp_path, table):
    normal = [8, 2, 3, 16777216, 11, 0, 1.5, 0.25, 0, 0, 0, 0]
    alert = [0, 0, 0, 0, 0, 0, 0, 0, 4, 2, 1, 1]
    models = []
    for i, order in enumerate(([0, 1, 2, 3, 4], [4, 3, 1, 0, 2])):
        directory = tmp_path / str(i)
        write_parts(directory, table.take(order).select(table.column_names[::-1]))
        loaded, _ = features.load_snapshot(directory)
        train, held = features.split(loaded, CUTOFF)
        assert list(zip(train["sensor"].to_pylist(), train["source_host"].to_pylist(), strict=True)) == [
            ("s", "a"),
            ("s", "b"),
            ("z", "b"),
        ]
        assert held["source_host"].to_pylist() == ["attack", "benign"]
        x, y = features.matrix(train), features.matrix(held)
        assert x.dtype == y.dtype == np.float32
        np.testing.assert_array_equal(x, [normal, alert, normal])
        np.testing.assert_array_equal(y, [alert, normal])
        blob, _, _ = model.fit_export(x, np.array([0, 1, 0]), y)
        models.append(model_outputs(blob, np.vstack((x, y))))
    for first, second in zip(*models, strict=True):
        np.testing.assert_array_equal(first, second)


@pytest.mark.parametrize(
    "name,value,dtype",
    [
        ("sensor", None, pa.string()),
        ("source_host", 1, pa.int64()),
        ("connection_count_1m", 1, pa.int32()),
        ("total_orig_bytes", None, pa.int64()),
        ("mean_duration", 0, pa.int64()),
        ("failed_conn_ratio", None, pa.float64()),
        ("failed_conn_ratio", float("nan"), pa.float64()),
        ("max_duration", float("inf"), pa.float64()),
        ("mean_duration", 1e300, pa.float64()),
        ("window_start", START, pa.timestamp("ms", tz="UTC")),
        ("window_start", START.replace(tzinfo=None), pa.timestamp("us")),
        ("window_end", None, pa.timestamp("us", tz="UTC")),
        ("window_end", CUTOFF + timedelta(seconds=1), pa.timestamp("us", tz="UTC")),
        ("feature_ready_time", START, pa.timestamp("us", tz="UTC")),
    ],
)
def test_reject_invalid_silver_data(tmp_path, table, name, value, dtype):
    invalid = table.set_column(
        table.schema.get_field_index(name), name, pa.array([value] * len(table), type=dtype)
    )
    write_parts(tmp_path / "snapshot", invalid)
    with pytest.raises((ValueError, TypeError)):
        loaded, _ = features.load_snapshot(tmp_path / "snapshot")
        for partition in features.split(loaded, CUTOFF):
            features.matrix(partition)


@pytest.mark.parametrize("problem", ["duplicate", "missing", "no-train", "no-held"])
def test_invalid_partition(tmp_path, table, problem):
    cutoff = {"no-train": START, "no-held": CUTOFF + MINUTE}.get(problem, CUTOFF)
    if problem == "duplicate":
        table = pa.concat_tables([table, table.slice(0, 1)])
    if problem == "missing":
        table = table.drop(["distinct_sid_count"])
    write_parts(tmp_path / "snapshot", table)
    with pytest.raises((ValueError, KeyError)):
        loaded, _ = features.load_snapshot(tmp_path / "snapshot")
        for partition in features.split(loaded, cutoff):
            features.matrix(partition)


def test_export_against_independent_training_oracle():
    rng = np.random.default_rng(17)
    train = rng.normal(size=(100, 12)).astype(np.float32)
    held = np.stack([np.zeros(12), np.full(12, 100)]).astype(np.float32)
    targets = (train[:, 0] > 0).astype(np.int64)
    reference = RandomForestClassifier(n_estimators=100, random_state=42, n_jobs=1).fit(train, targets)
    for samples in (held, -held):
        blob, labels, _ = model.fit_export(train, targets, samples)
        np.testing.assert_array_equal(np.ravel(labels), reference.predict(samples))
        for inputs in (train, samples, samples[:1]):
            signed, scores = model_outputs(blob, inputs)
            assert np.isfinite(scores).all()
            np.testing.assert_allclose(scores, reference.predict_proba(inputs), atol=1e-5, rtol=0)
            np.testing.assert_array_equal(signed, reference.predict(inputs))
            np.testing.assert_array_equal(signed, scores.argmax(axis=1))


@pytest.mark.parametrize("attack, label", [(0.5, 0), (0.500001, 1), (0.499999, 0)])
def test_first_maximum(attack, label):
    probabilities = np.array([[1 - attack, attack]], dtype=np.float32)
    labels = np.array([label], dtype=np.int64)

    class Reference:
        def predict_proba(self, matrix):
            return probabilities

        def predict(self, matrix):
            return labels

    class Session:
        def run(self, names, inputs):
            return labels, probabilities

    model._check_parity(Reference(), Session(), np.zeros((1, 12), dtype=np.float32))


def labels_for(held, truth):
    records = held.select(KEY).to_pylist()
    for record, label in zip(records, truth, strict=True):
        record.update(window_start=record["window_start"].isoformat(), label=label)
    return records[::-1]


def test_evaluation_counts(tmp_path):
    held = pa.table(
        {
            "window_start": [START] * 6,
            "sensor": ["s"] * 6,
            "source_host": list("abcdef"),
            "alert_count_1m": [0, 3, 1, 2, 0, 0],
        }
    )
    targets = [1, 1, 1, 0, 0, 0]
    report = evaluation.evaluate(held, targets, [1, 1, 0, 1, 0, 0])
    assert report["support"] == {"attack": 3, "benign": 3}
    assert report["confusion"] == {"tp": 2, "fp": 1, "tn": 2, "fn": 1}
    assert report["cross_tab"] == {
        "attack": {"ml_only": 1, "both": 1, "snort_only": 1, "neither": 0},
        "benign": {"ml_only": 0, "both": 1, "snort_only": 0, "neither": 2},
    }
    assert report["overlap_totals"] == {"ml_only": 1, "both": 2, "snort_only": 1, "neither": 2}
    assert [report[key] for key in ("precision", "recall", "f1", "benign_false_positive_rate")] == (
        pytest.approx([2 / 3, 2 / 3, 2 / 3, 1 / 3])
    )
    no_alert = evaluation.evaluate(held, targets, [0] * 6)
    assert json.loads(json.dumps(no_alert, allow_nan=False))["precision"] is None


@pytest.mark.parametrize(
    "problem",
    [
        "missing",
        "duplicate",
        "conflict",
        "unknown",
        "outside",
        "one-class",
        "one-class-train",
    ],
)
def test_invalid_labels(tmp_path, table, problem):
    train, held = features.split(table, CUTOFF)
    records = labels_for(held, ["attack", "benign"]) + labels_for(train, ["benign", "attack", "benign"])
    if problem == "missing":
        records.pop()
    elif problem == "duplicate":
        records.append(records[0])
    elif problem == "conflict":
        records.append(records[0] | {"label": "attack"})
    elif problem == "unknown":
        records[0]["label"] = "uncertain"
    elif problem == "outside":
        records.append(records[0] | {"sensor": "absent"})
    elif problem == "one-class-train":
        records[3]["label"] = "benign"
    else:
        records[0]["label"] = "attack"
    path = tmp_path / "labels.json"
    path.write_text(json.dumps(records))
    with pytest.raises(ValueError):
        evaluation.join_labels(path, train, held)


@pytest.fixture
def cli_args(tmp_path, table, monkeypatch):
    for name in ("RUSTFS_ACCESS_KEY", "RUSTFS_SECRET_KEY"):
        monkeypatch.delenv(name, raising=False)
    write_parts(tmp_path / "export", table)
    train, held = features.split(table, CUTOFF)
    path = tmp_path / "labels.json"
    records = labels_for(train, ["benign", "attack", "benign"]) + labels_for(held, ["attack", "benign"])
    path.write_text(json.dumps(records))
    return [
        "ids-baseline",
        "--snapshot-dir",
        str(tmp_path / "export"),
        "--labels",
        str(path),
        "--output-dir",
        str(tmp_path / "models"),
        "--model-version",
        "v1",
        "--split-cutoff",
        CUTOFF.isoformat(),
    ]


@pytest.mark.parametrize(("option", "identity"), [("--fixture-id", "scenario"), ("--snapshot-id", 12345)])
def test_cli_manifest_consumer(tmp_path, cli_args, table, option, identity):
    args = [*cli_args, option, str(identity)]
    main(args)
    bundle = tmp_path / "models" / "v1"
    contents = {p.name: p.read_bytes() for p in bundle.iterdir()}
    assert set(contents) == {"manifest.json", "model.onnx", "evaluation.json"}
    manifest = json.loads(contents["manifest.json"])
    report = json.loads(contents["evaluation.json"])
    key = option[2:].replace("-", "_")
    assert manifest[key] == report[key] == identity
    assert manifest["model_version"] == "v1"
    assert manifest["table"] == "lake.silver.security_features_1m"
    assert manifest["partition_counts"] == {"train": 3, "held_out": 2}
    assert datetime.fromisoformat(manifest["split_cutoff"]) == CUTOFF
    assert manifest["label_source"] == str(tmp_path / "labels.json")
    assert manifest["label_sha256"] == hashlib.sha256((tmp_path / "labels.json").read_bytes()).hexdigest()
    assert manifest["input_files"] == [
        {"path": p.name, "sha256": hashlib.sha256(p.read_bytes()).hexdigest()}
        for p in sorted((tmp_path / "export").glob("*.parquet"))
    ]
    assert manifest["sha256"] == {
        name: hashlib.sha256(contents[name]).hexdigest() for name in ("model.onnx", "evaluation.json")
    }
    contract = manifest["feature_contract"]
    assert contract["version"] == 1
    assert contract["features"] == [*NAMES, "mean_duration_missing", "max_duration_missing"]
    assert contract["source_types"] == ["int64"] * 5 + ["float64"] * 3 + ["int64"] * 2
    assert manifest["inputs"] == [{"name": "features", "shape": [None, 12], "type": "tensor(float)"}]
    parity = manifest["parity"]
    assert parity["absolute_tolerance"] == 1e-5 and parity["relative_tolerance"] == 0
    assert 0 <= parity["max_absolute_error"] <= 1e-5
    assert manifest["model_type"] == "random_forest_classifier"
    assert manifest["classes"] == {"0": "benign", "1": "attack"}
    assert manifest["opsets"]["ai.onnx.ml"] > 0
    libraries = ("numpy", "scikit-learn", "onnx", "onnxruntime", "skl2onnx")
    assert all(manifest["versions"][lib] for lib in libraries)
    params = dict(n_estimators=100, random_state=42, n_jobs=1)
    assert params.items() <= manifest["model_parameters"].items()
    train, held = features.split(table, CUTOFF)
    reference = RandomForestClassifier(**params).fit(features.matrix(train), [0, 1, 0])
    runtime = ort.InferenceSession(contents["model.onnx"], providers=[parity["provider"]])
    for batch in (features.matrix(held), features.matrix(held)[:1]):
        signed, scores = runtime.run(
            [manifest["output_label"], manifest["output_probability"]], {manifest["inputs"][0]["name"]: batch}
        )
        np.testing.assert_array_equal(signed.ravel(), reference.predict(batch))
        np.testing.assert_allclose(scores, reference.predict_proba(batch), atol=1e-5, rtol=0)
    with pytest.raises(FileExistsError):
        main([*cli_args, "--fixture-id", "different"])
    assert {p.name: p.read_bytes() for p in bundle.iterdir()} == contents


@pytest.mark.parametrize("fault", ["nonfinite", "score", "label", "shape"])
def test_failed_runtime_parity_prevents_publication(tmp_path, cli_args, monkeypatch, fault):
    class FaultySession(ort.InferenceSession):
        def run(self, names, inputs, *args, **kwargs):
            outputs = super().run(names, inputs, *args, **kwargs)
            if len(inputs["features"]) == 2:
                score = 1
                if fault == "nonfinite":
                    outputs[score].flat[0] = np.nan
                elif fault == "score":
                    outputs[score].flat[0] += 0.01
                elif fault == "label":
                    outputs[0].flat[0] ^= 1
                else:
                    outputs[score] = outputs[score].reshape(-1)
            return outputs

    monkeypatch.setattr(model, "InferenceSession", FaultySession)
    with pytest.raises(ValueError, match="probability|labels"):
        main([*cli_args, "--fixture-id", "scenario"])
    assert not list((tmp_path / "models").glob("*"))


@pytest.mark.parametrize("index", [0, 1], ids=["label", "probability"])
def test_unexpected_output_name_prevents_publication(tmp_path, cli_args, monkeypatch, index):
    convert = model.convert_sklearn

    def rename_output(*args, **kwargs):
        exported = convert(*args, **kwargs)
        output = exported.graph.output[index]
        for node in exported.graph.node:
            for position, name in enumerate(node.output):
                if name == output.name:
                    node.output[position] = "unexpected"
        output.name = "unexpected"
        return exported

    monkeypatch.setattr(model, "convert_sklearn", rename_output)
    with pytest.raises(ValueError, match="Unexpected ONNX output names"):
        main([*cli_args, "--fixture-id", "scenario"])
    assert not (tmp_path / "models" / "v1").exists()


def test_held_out_changes_preserve_fitted_model(tmp_path, cli_args, table):
    main([*cli_args, "--fixture-id", "original"])
    changed = table.to_pylist()
    for record in changed:
        if record["feature_ready_time"] > CUTOFF:
            record.update(connection_count_1m=500000, mean_duration=12345.0)
    modified = pa.Table.from_pylist(changed, schema=table.schema)
    write_parts(tmp_path / "changed", modified)
    train, held = features.split(modified, CUTOFF)
    labels = tmp_path / "reversed.json"
    records = labels_for(train, ["benign", "attack", "benign"]) + labels_for(held, ["benign", "attack"])
    labels.write_text(json.dumps(records))
    args = cli_args.copy()
    args[args.index("--snapshot-dir") + 1] = str(tmp_path / "changed")
    args[args.index("--labels") + 1] = str(labels)
    args[args.index("--model-version") + 1] = "v2"
    main([*args, "--fixture-id", "changed"])
    original, updated = [(tmp_path / "models" / v / "model.onnx").read_bytes() for v in ("v1", "v2")]
    assert original == updated
    x = features.matrix(train)
    for first, second in zip(model_outputs(original, x), model_outputs(updated, x), strict=True):
        np.testing.assert_array_equal(first, second)


def test_duration_indicators_are_independent(table):
    records = table.slice(0, 2).to_pylist()
    records[0].update(mean_duration=None, max_duration=0.0)
    records[1].update(mean_duration=0.0, max_duration=None)
    values = features.matrix(pa.Table.from_pylist(records, schema=table.schema))
    np.testing.assert_array_equal(values[:, [5, 6, 10, 11]], [[0, 0, 1, 0], [0, 0, 0, 1]])


def test_raw_iceberg_data_is_rejected(tmp_path, table):
    (tmp_path / "metadata").mkdir()
    write_parts(tmp_path / "data", table)
    partition = tmp_path / "data" / "day=1"
    write_parts(partition, table)
    for directory in (tmp_path, tmp_path / "data", partition):
        with pytest.raises(ValueError, match="Iceberg"):
            features.load_snapshot(directory)


@pytest.mark.parametrize("suffix", ["csv", "jsonl"])
def test_alternate_label_formats(tmp_path, table, suffix):
    train, held = features.split(table, CUTOFF)
    records = labels_for(held, ["attack", "benign"]) + labels_for(train, ["benign", "attack", "benign"])
    path = tmp_path / f"labels.{suffix}"
    if suffix == "csv":
        with path.open("w", newline="") as stream:
            writer = csv.DictWriter(stream, fieldnames=[*KEY, "label"])
            writer.writeheader()
            writer.writerows(records)
    else:
        path.write_text("\n".join(json.dumps(record) for record in records))
    _, targets, digest = evaluation.join_labels(path, train, held)
    assert digest == hashlib.sha256(path.read_bytes()).hexdigest()
    report = evaluation.evaluate(held, targets, [1, 0])
    assert report["confusion"] == {"tp": 1, "fp": 0, "tn": 1, "fn": 0}


def test_label_submicrosecond_mismatch(tmp_path, table):
    train, held = features.split(table, CUTOFF)
    records = labels_for(held, ["attack", "benign"]) + labels_for(train, ["benign", "attack", "benign"])
    records[0]["window_start"] = records[0]["window_start"].replace("+", ".0000001+")
    path = tmp_path / "labels.json"
    path.write_text(json.dumps(records))
    with pytest.raises(ValueError, match="precision"):
        evaluation.join_labels(path, train, held)
