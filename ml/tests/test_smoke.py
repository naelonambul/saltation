import hashlib
import json
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path
from threading import Barrier

import pyarrow as pa
import pyarrow.parquet as pq
import pytest
from onnxruntime import InferenceSession

from saltation_ml import archive, smoke
from saltation_ml.cli import main
from saltation_ml.config import MlConfig


@pytest.fixture(autouse=True)
def classic_environment(monkeypatch):
    for name in list(os.environ):
        if name.startswith(("RUSTFS_", "LAKEKEEPER_", "SAIL_")):
            monkeypatch.delenv(name)


@pytest.mark.parametrize("module", [False, True])
def test_entry_point_help(module):
    cmd = (
        [sys.executable, "-m", "saltation_ml"]
        if module
        else [str(Path(sys.executable).with_name("saltation-ml"))]
    )
    help_text = subprocess.check_output([*cmd, "--help"], text=True)
    assert "fds-baseline" in help_text and "ids-baseline" in help_text


@pytest.fixture
def config(tmp_path):
    source = tmp_path / "snapshot"
    source.mkdir()
    columns = ["channel_code", "event_type_code", "payload_len", "is_night_kst", "label"]
    types = ["bigint", "bigint", "int", "int", "int"]
    parts = []
    for index in range(2):
        path = source / f"part-{index:05}.parquet"
        rows = pa.table(
            dict(
                zip(
                    columns,
                    [
                        pa.array([3_100_200_500] * 4),
                        pa.array([3_210_100_400 + index] * 4),
                        pa.array([index * 100] * 4, type=pa.int32()),
                        pa.array([index] * 4, type=pa.int32()),
                        pa.array([index] * 4, type=pa.int32()),
                    ],
                    strict=True,
                )
            )
        )
        pq.write_table(rows, path)
        parts.append({"name": path.name, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()})
    manifest = {
        "source_table": "lake.ai_ready.bank_features",
        "snapshot_id": 9007199254740999,
        "row_count": 8,
        "parts": parts,
        "schema": [{"name": name, "type": typ} for name, typ in zip(columns, types, strict=True)],
    }
    (source / "manifest.json").write_text(json.dumps(manifest))
    return MlConfig(snapshot_dir=source, output_dir=tmp_path / "models", model_version="candidate")


def test_cli_multipart_publication_and_retry(config, capsys):
    args = [
        "fds-baseline",
        "--snapshot-dir",
        str(config.snapshot_dir),
        "--output-dir",
        str(config.output_dir),
        "--model-version",
        config.model_version,
        "--seed",
        "17",
    ]
    main(args)
    summary = json.loads(capsys.readouterr().out)
    model = (config.output_dir / summary["model_key"]).read_bytes()
    raw = (config.output_dir / summary["metadata_key"]).read_bytes()
    metadata = json.loads(raw)
    assert summary["metadata_sha256"] == hashlib.sha256(raw).hexdigest()
    assert metadata["model_sha256"] == hashlib.sha256(model).hexdigest()
    assert metadata["input_manifest"] == json.loads((config.snapshot_dir / "manifest.json").read_bytes())
    assert metadata["seed"] == 17
    assert metadata["accuracy"] == 1
    assert metadata["max_abs_diff"] < 1e-4
    assert InferenceSession(model, providers=["CPUExecutionProvider"]).get_inputs()[0].shape == [None, 4]
    main(args)
    assert json.loads(capsys.readouterr().out) == summary
    assert json.loads((config.output_dir / "latest.json").read_bytes()) == summary


@pytest.mark.parametrize(
    "fault", ["source", "id", "count", "schema", "hash", "duplicate", "extra", "path", "physical_schema"]
)
def test_invalid_exports_fail_before_publication(config, fault):
    path = config.snapshot_dir / "manifest.json"
    manifest = json.loads(path.read_bytes())
    part = manifest["parts"][0]
    if fault == "source":
        manifest["source_table"] = "lake.bronze.raw_bank_events"
    elif fault == "id":
        manifest["snapshot_id"] = True
    elif fault == "count":
        manifest["row_count"] += 1
    elif fault == "schema":
        manifest["schema"].reverse()
    elif fault == "hash":
        part["sha256"] = "0" * 64
    elif fault == "duplicate":
        manifest["parts"].append(part)
    elif fault == "extra":
        (path.parent / "unexpected.parquet").touch()
    elif fault == "path":
        part["name"] = "../outside.parquet"
    else:
        parquet = path.parent / part["name"]
        pq.write_table(pa.table({"label": [0]}), parquet)
        part["sha256"] = hashlib.sha256(parquet.read_bytes()).hexdigest()
    path.write_text(json.dumps(manifest))
    with pytest.raises(ValueError):
        smoke.run_smoke(config)
    assert not config.output_dir.exists()


def test_training_rejects_null_features_and_one_class(config):
    _, rows = smoke.load_snapshot(config.snapshot_dir)
    with pytest.raises(ValueError, match="finite"):
        smoke.train_and_verify(rows.set_column(0, "channel_code", pa.nulls(len(rows), pa.int64())), 42)
    with pytest.raises(ValueError, match="both binary"):
        smoke.train_and_verify(rows.slice(0, 4), 42)


def test_concurrent_conflict_preserves_winner(config, monkeypatch):
    barrier = Barrier(2)
    publish = archive._publish

    def simultaneous(stage, target):
        barrier.wait(timeout=10)
        publish(stage, target)

    monkeypatch.setattr(archive, "_publish", simultaneous)

    def run(seed):
        try:
            smoke.run_smoke(replace(config, seed=seed))
        except FileExistsError:
            return None
        return seed

    with ThreadPoolExecutor(max_workers=2) as pool:
        results = list(pool.map(run, [42, 99]))
    assert results.count(None) == 1
    latest = json.loads((config.output_dir / "latest.json").read_bytes())
    metadata = json.loads((config.output_dir / latest["metadata_key"]).read_bytes())
    assert metadata["seed"] in results
    model = (config.output_dir / latest["model_key"]).read_bytes()
    assert metadata["model_sha256"] == hashlib.sha256(model).hexdigest()


def test_interrupted_publication_keeps_latest(config, monkeypatch):
    smoke.run_smoke(config)
    pointer = config.output_dir / "latest.json"
    before = pointer.read_bytes()

    def interrupt(stage, target):
        raise OSError("interrupted")

    monkeypatch.setattr(archive, "_publish", interrupt)
    with pytest.raises(OSError, match="interrupted"):
        smoke.run_smoke(replace(config, model_version="next"))
    assert pointer.read_bytes() == before
    assert {p.name for p in config.output_dir.iterdir()} == {"candidate", "latest.json"}
