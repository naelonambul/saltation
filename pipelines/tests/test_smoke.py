import os
import subprocess
import sys
from contextlib import contextmanager, nullcontext
from pathlib import Path
from unittest.mock import Mock

import pytest

from saltation_pipelines import bronze_yarn, cli
from saltation_pipelines.config import parse_args

OUTPUT = "hdfs://namenode:8020/exports/pinned"
CHECKPOINT = "hdfs://namenode:8020/checkpoints/test"


@pytest.fixture(autouse=True)
def classic_environment(monkeypatch):
    for name in list(os.environ):
        if name.startswith(("RUSTFS_", "LAKEKEEPER_", "SAIL_")):
            monkeypatch.delenv(name)


@pytest.mark.parametrize("module", [False, True])
def test_entry_point_help(module):
    command = (
        [sys.executable, "-m", "saltation_pipelines"]
        if module
        else [str(Path(sys.executable).with_name("saltation-pipelines"))]
    )
    help_text = subprocess.check_output([*command, "--help"], text=True)
    for name in (
        "bank-bronze",
        "security-bronze",
        "security-silver",
        "bank-transform",
        "bank-snapshot-export",
    ):
        assert name in help_text


@pytest.fixture
def runtime(monkeypatch):
    spark = object()
    state = {"locked": False}

    @contextmanager
    def lock(session):
        assert session is spark
        state["locked"] = True
        try:
            yield
        finally:
            state["locked"] = False

    monkeypatch.setattr(cli, "spark_session", lambda job: nullcontext(spark))
    monkeypatch.setattr(bronze_yarn, "writer_lock", lock)
    return spark, state


@pytest.mark.parametrize(("mode", "topic"), [("bank", "events"), ("security", "security_events")])
def test_bronze_dispatch(runtime, monkeypatch, capsys, mode, topic):
    spark, state = runtime

    def ingest(*args):
        assert state["locked"]
        assert args == (spark, "broker:9092", topic, CHECKPOINT, mode)
        return 31

    monkeypatch.setattr(bronze_yarn, "ingest", ingest)
    cli.main(
        [f"{mode}-bronze", "--bootstrap-servers", "broker:9092", "--topic", topic, "--checkpoint", CHECKPOINT]
    )
    assert capsys.readouterr().out == "BRONZE_SNAPSHOT_ID=31\n"
    assert not state["locked"]


def test_security_silver_dispatch(runtime, monkeypatch):
    spark, state = runtime

    def publish(session, args):
        assert session is spark and state["locked"]
        assert args.snapshot_id == 31
        assert args.start_time.isoformat() == "2026-12-01T00:00:00+00:00"
        assert args.end_time is None

    monkeypatch.setattr(bronze_yarn, "publish_security", publish)
    cli.main(["security-silver", "--snapshot-id", "31", "--start-time", "2026-12-01T00:00Z"])


def test_bank_transform_dispatch(runtime, monkeypatch, capsys):
    from saltation_pipelines import smoke

    spark, state = runtime

    def transform(session, snapshot):
        assert session is spark and state["locked"]
        assert snapshot == 31
        return {"ai_ready_snapshot_id": 47}

    monkeypatch.setattr(smoke, "bank_transform", transform)
    cli.main(["bank-transform", "--snapshot-id", "31"])
    assert capsys.readouterr().out == '{"ai_ready_snapshot_id": 47}\n'


@pytest.mark.parametrize("features", [False, True])
def test_pinned_export_dispatch(runtime, monkeypatch, features):
    spark, _ = runtime
    export = Mock(return_value=None)
    monkeypatch.setattr(bronze_yarn, "writer_lock", Mock(side_effect=AssertionError))
    args = ["bank-snapshot-export", "--snapshot-id", "47", "--output", OUTPUT]
    if features:
        from saltation_pipelines import smoke

        monkeypatch.setattr(smoke, "export_features", export)
        args.extend(["--format", "feature-parquet"])
    else:
        monkeypatch.setattr(bronze_yarn, "read_snapshot", export)
    cli.main(args)
    export.assert_called_once_with(spark, 47, OUTPUT)


@pytest.mark.parametrize(
    "args",
    [
        [],
        ["bank-transform"],
        ["bank-transform", "--snapshot-id", "0"],
        ["bank-transform", "--snapshot-id", str(2**63)],
        ["bank-snapshot-export", "--snapshot-id", "42", "--output", "/tmp/local"],
        ["security-silver", "--start-time", "2026-12-02T00:00Z", "--end-time", "2026-12-01T00:00Z"],
        ["security-bronze", "--bootstrap-servers", "broker", "--topic", "bank", "--checkpoint", CHECKPOINT],
    ],
)
def test_invalid_job_arguments(args):
    with pytest.raises(SystemExit) as error:
        parse_args(args)
    assert error.value.code == 2


def test_session_preserves_cluster_settings_and_stops_on_failure(monkeypatch):
    from pyspark import SparkConf, SparkContext
    from pyspark.sql import SparkSession

    from saltation_pipelines.session import spark_session

    cluster = {
        "spark.master": "yarn",
        "spark.sql.catalog.lake.warehouse": "hdfs://cluster/isolated/warehouse",
    }
    monkeypatch.setenv("SPARK_CONF_DIR", "/cluster/conf")
    initialize = Mock()
    monkeypatch.setattr(SparkContext, "_ensure_initialized", initialize)
    conf = SparkConf(loadDefaults=False).setAll(cluster.items())
    monkeypatch.setattr("pyspark.SparkConf", Mock(side_effect=[SparkConf(loadDefaults=False), conf]))
    spark = Mock()
    builder = Mock()
    monkeypatch.setattr(SparkSession, "builder", builder)
    builder.config.return_value.appName.return_value.getOrCreate.return_value = spark
    with pytest.raises(RuntimeError, match="job failed"), spark_session("security-silver") as session:
        assert session is spark
        raise RuntimeError("job failed")
    initialize.assert_called_once()
    builder.config.assert_called_once_with(conf=conf)
    assert conf.get("spark.sql.catalog.lake.warehouse") == cluster["spark.sql.catalog.lake.warehouse"]
    assert conf.get("spark.sql.catalog.lake.type") == "hadoop"
    spark.conf.set.assert_called_once_with("spark.sql.session.timeZone", "UTC")
    spark.stop.assert_called_once()
