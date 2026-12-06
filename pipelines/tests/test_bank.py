import hashlib
import json
import os
import shutil
import sqlite3
from datetime import date
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call
from zlib import crc32

import pytest

from saltation_pipelines import smoke


@pytest.fixture(scope="module")
def spark():
    if os.getenv("SALTATION_TEST_SPARK") != "1":
        pytest.skip("set SALTATION_TEST_SPARK=1 for local Spark integration")
    from pyspark.sql import SparkSession

    session = (
        SparkSession.builder.master("local[1]")
        .appName("bank-tests")
        .config("spark.sql.session.timeZone", "UTC")
        .config("spark.sql.shuffle.partitions", "1")
        .getOrCreate()
    )
    yield session
    session.stop()


def test_bank_frames(spark):
    columns = ["event_id", "recorded_at", "occurred_at", "channel", "event_type", "request_id", "payload"]
    bronze = spark.createDataFrame(
        [
            ("a", "02", "2026-12-02T00:00:00Z", "ATM", "transfer", "r2", "{}"),
            ("a", "01", "2026-12-01T15:00:00Z", "APP", "login", "r1", "{}"),
            ("b", "03", "2026-12-02T01:00:00Z", "APP", "request.completed", "r1", "x" * 21),
        ],
        columns,
    )
    silver, gold, features = smoke._bank_frames(bronze)
    assert silver.count() == 2
    assert [tuple(row) for row in gold.collect()] == [(date(2026, 12, 2), "APP", 2, 1)]
    assert sorted(
        tuple(row) for row in features.select("payload_len", "is_night_kst", "label").collect()
    ) == [(2, 1, 0), (21, 0, 1)]


def test_snapshot_reads_selected_version():
    spark = Mock()
    result = smoke._snapshot(spark, smoke.BANK_BRONZE, 42)
    spark.read.option.assert_called_once_with("snapshot-id", "42")
    spark.read.option.return_value.table.assert_called_once_with(smoke.BANK_BRONZE)
    assert result is spark.read.option.return_value.table.return_value


def test_export_features_manifest_and_collision(spark, tmp_path, monkeypatch):
    rows = spark.createDataFrame([(11, 1), (22, 0)], "channel_code long, label int").repartition(2)
    snapshot = Mock(return_value=rows)
    monkeypatch.setattr(smoke, "_snapshot", snapshot)
    output = tmp_path / "features"
    manifest = smoke.export_features(spark, 37, output.as_uri())
    snapshot.assert_called_once_with(spark, smoke.BANK_FEATURES, 37)
    assert json.loads((output / "manifest.json").read_text()) == manifest
    parts = sorted(output.glob("*.parquet"))
    assert parts
    assert manifest == {
        "source_table": "lake.ai_ready.bank_features",
        "snapshot_id": 37,
        "row_count": 2,
        "schema": [{"name": "channel_code", "type": "bigint"}, {"name": "label", "type": "int"}],
        "parts": [
            {"name": part.name, "sha256": hashlib.sha256(part.read_bytes()).hexdigest()} for part in parts
        ],
    }
    with pytest.raises(FileExistsError):
        smoke.export_features(spark, 38, output.as_uri())
    assert json.loads((output / "manifest.json").read_text()) == manifest


# Compile the DataFrame operations used by the transform into SQLite expressions.
# SQLite executes sorting, windowing, filtering and aggregation against fixture rows.
class Expr(str):
    def alias(self, name):
        return Expr(f"{self} AS {name}")

    def over(self, window):
        return Expr(f"{self} OVER ({window})")

    def __eq__(self, other):
        return Expr(f"({self} = {other!r})")

    def __lt__(self, other):
        return Expr(f"({self} < {other!r})")

    def __gt__(self, other):
        return Expr(f"({self} > {other!r})")

    def __and__(self, other):
        return Expr(f"({self} AND {other})")

    def __or__(self, other):
        return Expr(f"({self} OR {other})")

    def otherwise(self, value):
        return Expr(f"{self} ELSE {value} END")


class Frame(str):
    def withColumn(self, name, expr):
        return Frame(f"SELECT *, {expr} AS {name} FROM ({self})")

    def filter(self, expr):
        return Frame(f"SELECT * FROM ({self}) WHERE {expr}")

    def select(self, *cols):
        return Frame(f"SELECT {', '.join(cols)} FROM ({self})")

    def groupBy(self, *cols):
        def agg(*aggregates):
            return Frame(f"{self.select(*cols, *aggregates)} GROUP BY {', '.join(cols)}")

        return SimpleNamespace(agg=agg)


def test_bank_transform_rows(monkeypatch):
    from pyspark.sql import Window
    from pyspark.sql import functions as F

    def partition(*keys):
        def order(*cols):
            return f"PARTITION BY {', '.join(keys)} ORDER BY {', '.join(cols)}"

        return SimpleNamespace(orderBy=order)

    monkeypatch.setattr(Window, "partitionBy", partition)
    funcs = {
        "col": Expr,
        "row_number": lambda: Expr("row_number()"),
        "to_timestamp": lambda col: Expr(f"datetime({col})"),
        "from_utc_timestamp": lambda col, zone: Expr(f"datetime({col}, '{offsets[zone]}')"),
        "to_date": lambda col: Expr(f"date({col})"),
        "hour": lambda col: Expr(f"CAST(strftime('%H', {col}) AS INTEGER)"),
        "length": lambda col: Expr(f"length({col})"),
        "crc32": lambda col: Expr(f"crc32({col})"),
        "count": lambda col: Expr(f"count({col})"),
        "countDistinct": lambda col: Expr(f"count(DISTINCT {col})"),
        "when": lambda cond, value: Expr(f"CASE WHEN {cond} THEN {value}"),
    }
    offsets = {"Asia/Seoul": "+9 hours"}
    for name, func in funcs.items():
        monkeypatch.setattr(F, name, func)
    db = sqlite3.connect(":memory:")
    try:
        db.create_function("crc32", 1, lambda value: crc32(value.encode()))
        db.execute(
            "CREATE TABLE events(event_id,recorded_at,occurred_at,channel,event_type,request_id,payload)"
        )
        db.executemany(
            "INSERT INTO events VALUES(?,?,?,?,?,?,?)",
            [
                ("a", "02", "2026-12-02T01:00:00Z", "ATM", "transfer", "r2", "{}"),
                ("a", "01", "2026-12-01T15:00:00Z", "APP", "login", "r1", "{}"),
                ("b", "03", "2026-12-01T21:00:00Z", "APP", "request.completed", "r1", "x" * 21),
                ("c", "04", "2026-12-01T14:59:59Z", "ATM", "transfer", None, "{}"),
            ],
        )
        silver, gold, features = smoke._bank_frames(Frame("SELECT * FROM events"))
        assert db.execute(f"SELECT event_id, channel FROM ({silver}) ORDER BY event_id").fetchall() == [
            ("a", "APP"),
            ("b", "APP"),
            ("c", "ATM"),
        ]
        assert sorted(db.execute(gold)) == [("2026-12-01", "ATM", 1, 0), ("2026-12-02", "APP", 2, 1)]
        assert sorted(db.execute(features)) == sorted(
            [
                (crc32(b"APP"), crc32(b"login"), 2, 1, 0),
                (crc32(b"APP"), crc32(b"request.completed"), 21, 0, 1),
                (crc32(b"ATM"), crc32(b"transfer"), 2, 0, 1),
            ]
        )
    finally:
        db.close()


TABLES = (smoke.BANK_SILVER, smoke.BANK_GOLD, smoke.BANK_FEATURES)


@pytest.mark.parametrize(
    ("fault", "index"),
    [
        (None, None),
        *((fault, i) for fault in ("parent", "count") for i in range(3)),
    ],
)
def test_transform_checks_committed_snapshots(monkeypatch, fault, index):
    from pyspark.sql import functions as F

    spark = Mock()
    monkeypatch.setattr(F, "lit", lambda value: value)
    monkeypatch.setattr(F, "col", Mock())
    counts = (4, 2, 4)
    frames = [Mock() for _ in counts]
    for frame, count in zip(frames, counts, strict=True):
        frame.count.return_value = count
    snapshot = Mock()
    snapshot.return_value.count.side_effect = [
        5,
        *(n + int(fault == "count" and i == index) for i, n in enumerate(counts)),
    ]
    monkeypatch.setattr(smoke, "_snapshot", snapshot)
    build = Mock(return_value=frames)
    monkeypatch.setattr(smoke, "_bank_frames", build)
    heads = {table: iter([10 * i, 10 * i + 1]) for i, table in enumerate(TABLES, 1)}
    monkeypatch.setattr(smoke, "_head", lambda _, table: SimpleNamespace(snapshot_id=next(heads[table])))

    def metadata(name):
        i = [f"{table}.snapshots" for table in TABLES].index(name)
        parent = 99 if fault == "parent" and i == index else (i + 1) * 10
        result = Mock()
        result.filter.return_value.first.return_value = SimpleNamespace(parent_id=parent)
        return result

    spark.table.side_effect = metadata
    if fault:
        with pytest.raises(RuntimeError, match="Concurrent write" if fault == "parent" else "rows"):
            smoke.bank_transform(spark, 7)
        return
    summary = smoke.bank_transform(spark, 7)
    build.assert_called_once_with(snapshot.return_value)
    assert snapshot.call_args_list == [
        call(spark, smoke.BANK_BRONZE, 7),
        call(spark, smoke.BANK_SILVER, 11),
        call(spark, smoke.BANK_GOLD, 21),
        call(spark, smoke.BANK_FEATURES, 31),
    ]
    for frame, table in zip(frames, TABLES, strict=True):
        frame.writeTo.assert_called_once_with(table)
        frame.writeTo.return_value.overwrite.assert_called_once_with(True)
    assert summary == {
        "status": "ok",
        "bronze_snapshot_id": 7,
        "bronze_rows": 5,
        "silver_snapshot_id": 11,
        "silver_rows": 4,
        "gold_snapshot_id": 21,
        "gold_rows": 2,
        "ai_ready_snapshot_id": 31,
        "ai_ready_rows": 4,
    }


@pytest.mark.parametrize("fault", [None, "count", "schema", "existing", "race"])
def test_export_publication(tmp_path, monkeypatch, fault):
    spark = Mock()
    source = Mock()
    snapshot = Mock(return_value=source)
    monkeypatch.setattr(smoke, "_snapshot", snapshot)
    output = tmp_path / "features"
    parts = {"part-01.parquet": b"second payload", "part-00.parquet": b"first payload"}
    source.dtypes = [("channel_code", "bigint"), ("label", "int")]
    source.schema = [
        SimpleNamespace(name=name, dataType=Mock(simpleString=Mock(return_value=kind)))
        for name, kind in source.dtypes
    ]
    source.count.return_value = 2
    fs = Mock()

    class HadoopPath(type(output)):
        def getFileSystem(self, conf):
            return fs

        def getParent(self):
            return self.parent

        def getName(self):
            return self.name

        def toString(self):
            return str(self)

        toUri = Path.as_uri

    context = spark.sparkContext
    hadoop = context._jvm.org.apache.hadoop.fs
    hadoop.Path = HadoopPath
    fs.exists.side_effect = Path.exists
    fs.makeQualified.side_effect = lambda path: path
    fs.listStatus.side_effect = lambda path: [
        Mock(isFile=entry.is_file, getPath=Mock(return_value=entry)) for entry in path.iterdir()
    ]
    fs.open.side_effect = lambda path: path.open("rb")
    fs.create.side_effect = lambda path, overwrite: path.open("wb" if overwrite else "xb")
    fs.delete.side_effect = lambda path, recursive: shutil.rmtree(path) if path.exists() else False
    digest = context._jvm.org.apache.commons.codec.digest.DigestUtils
    digest.sha256Hex.side_effect = lambda stream: hashlib.sha256(stream.read()).hexdigest()
    context._gateway.new_array.side_effect = lambda kind, size: [None] * size

    def write(stage):
        directory = Path(stage)
        directory.mkdir()
        for name, data in parts.items():
            (directory / name).write_bytes(data)
        (directory / "_SUCCESS").touch()

    source.write.mode.return_value.parquet.side_effect = write

    def read(*files):
        assert {Path(path).name: Path(path).read_bytes() for path in files} == parts
        return SimpleNamespace(
            dtypes=[] if fault == "schema" else source.dtypes, count=lambda: 3 if fault == "count" else 2
        )

    spark.read.parquet.side_effect = read

    def competing_export():
        output.mkdir()
        (output / "manifest.json").write_bytes(b"other writer")

    def publish(stage, target, options):
        assert not options
        assert (stage / "manifest.json").is_file()
        if fault == "race":
            competing_export()
        if target.exists():
            raise FileExistsError(target)
        stage.rename(target)

    rename = hadoop.FileContext.getFileContext.return_value.rename
    rename.side_effect = publish
    if fault in ("schema", "count"):
        with pytest.raises(RuntimeError, match="schema or row count"):
            smoke.export_features(spark, 37, str(output))
        rename.assert_not_called()
        assert list(tmp_path.iterdir()) == []
    elif fault in ("existing", "race"):
        if fault == "existing":
            competing_export()
        with pytest.raises(FileExistsError):
            smoke.export_features(spark, 37, str(output))
        if fault == "existing":
            source.write.mode.assert_not_called()
        else:
            rename.assert_called_once()
        assert (output / "manifest.json").read_bytes() == b"other writer"
        assert list(tmp_path.iterdir()) == [output]
    else:
        manifest = smoke.export_features(spark, 37, str(output))
        assert manifest == json.loads((output / "manifest.json").read_bytes())
        assert manifest == {
            "source_table": "lake.ai_ready.bank_features",
            "snapshot_id": 37,
            "row_count": 2,
            "schema": [{"name": "channel_code", "type": "bigint"}, {"name": "label", "type": "int"}],
            "parts": [
                {"name": name, "sha256": hashlib.sha256(parts[name]).hexdigest()} for name in sorted(parts)
            ],
        }
        assert {file.name: file.read_bytes() for file in output.glob("*.parquet")} == parts
    snapshot.assert_called_once_with(spark, "lake.ai_ready.bank_features", 37)
