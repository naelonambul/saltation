import json
import sqlite3
import sys
from contextlib import closing
from datetime import UTC, datetime, timedelta
from unittest.mock import MagicMock

import pytest

from saltation_pipelines import bronze_yarn, silver_security
from saltation_pipelines.bronze_yarn import parse_args

START = datetime(2026, 1, 1, tzinfo=UTC)
SOURCE = "192.0.2.1"
ALERT = {
    "timestamp": "12/31-23:59:59.875000",
    "proto": "TCP",
    "src_addr": SOURCE,
    "src_port": 12345,
    "dst_addr": "192.0.2.2",
    "dst_port": 443,
    "gid": 1,
    "sid": 1000001,
    "rev": 2,
    "msg": "fixture",
    "action": "allow",
    "service": "https",
}
CONN = {
    "ts": START.timestamp() - 120.125,
    "uid": "flow",
    "id.orig_h": SOURCE,
    "id.orig_p": 12345,
    "id.resp_h": "192.0.2.2",
    "id.resp_p": 443,
    "proto": "tcp",
    "service": "https",
    "duration": 0.25,
    "orig_bytes": 7,
    "resp_bytes": 11,
    "conn_state": "SF",
}


def record(identity, sensor, kind, seconds, body):
    return identity, sensor, kind, START + timedelta(seconds=seconds), json.dumps(body)


def test_mixed_streams_reconcile_by_identity_sensor_and_observation_minute():
    records = [
        record("a1", "east", "alert", 1, ALERT),
        record("a2", "east", "alert", 2, ALERT | {"src_port": 12346}),
        record("a3", "west", "alert", 3, ALERT),
        record("a4", "east", "alert", 1.5, ALERT | {"sid": 1000002}),
        record("a5", "east", "alert", 1.75, ALERT | {"sid": None}),
        record(
            "c4",
            "east",
            "conn",
            5.5,
            CONN | {"uid": "reset", "conn_state": "RSTO", "id.resp_h": "192.0.2.3", "duration": 1.0},
        ),
        record("c1", "east", "conn", 4, CONN),
        record("c2", "east", "conn", 5, CONN | {"uid": "second", "conn_state": "REJ", "duration": 1.75}),
        record("c3", "east", "conn", 60, CONN | {"uid": "late", "conn_state": "S0"}),
    ]
    with closing(sqlite3.connect(":memory:")) as db:
        db.execute("CREATE TABLE alerts(content_id, sensor, observed_time, src_addr, sid)")
        db.execute("""CREATE TABLE connections(content_id, sensor, observed_time, orig_h, resp_h,
                   resp_p, orig_bytes, resp_bytes, duration, conn_state)""")
        for identity, sensor, kind, observed, raw in records:
            observed_us = int(observed.timestamp() * 1_000_000)
            decoded = silver_security._decode(identity, sensor, observed_us, raw, kind)
            body = json.loads(raw)
            assert decoded[2:4] == (body["proto"], body["service"])
            if kind == "alert":
                assert decoded[8:] == (1, body["sid"], 2, "allow", "fixture")
                assert decoded[:2] == (ALERT["timestamp"], int(START.timestamp() * 1_000_000) - 125_000)
                assert decoded[4:8] == (SOURCE, body["src_port"], ALERT["dst_addr"], 443)
                db.execute(
                    "INSERT INTO alerts VALUES (?,?,?,?,?)",
                    (identity, sensor, observed_us, decoded[4], decoded[9]),
                )
            else:
                assert decoded[8:11] == (body["uid"], body["conn_state"], None)
                assert decoded[1] == int(START.timestamp() * 1_000_000) - 120_125_000
                assert decoded[4:8] == (SOURCE, 12345, body["id.resp_h"], 443)
                db.execute(
                    "INSERT INTO connections VALUES (?,?,?,?,?,?,?,?,?,?)",
                    (
                        identity,
                        sensor,
                        observed_us,
                        decoded[4],
                        decoded[6],
                        decoded[7],
                        decoded[-2],
                        decoded[-1],
                        decoded[-3],
                        decoded[9],
                    ),
                )

        check_features(db)


def check_features(db):
    minute = 60_000_000
    start = int(START.timestamp() * 1_000_000)
    end = start + minute
    db.execute("""
        CREATE TEMP VIEW features AS
        WITH events AS (
            SELECT sensor, src_addr AS source_host, observed_time, sid,
                   NULL AS resp_h, NULL AS resp_p, NULL AS orig_bytes, NULL AS resp_bytes,
                   NULL AS duration, NULL AS conn_state, 1 AS alert, 0 AS flow
            FROM alerts
            UNION ALL
            SELECT sensor, orig_h, observed_time, NULL, resp_h, resp_p,
                   orig_bytes, resp_bytes, duration, conn_state, 0, 1
            FROM connections
        ), bucketed AS (
            SELECT *, observed_time - ((observed_time % 60000000 + 60000000) % 60000000) AS window_start
            FROM events
        ), grouped AS (
            SELECT sensor, source_host, window_start, window_start + 60000000 AS window_end,
                   MAX(observed_time) AS max_observed_time,
                   SUM(alert) AS alert_count_1m, SUM(flow) AS connection_count_1m,
                   COUNT(DISTINCT sid) AS distinct_sid_count,
                   COUNT(DISTINCT resp_h) AS distinct_dst_ips, COUNT(DISTINCT resp_p) AS distinct_dst_ports,
                   COALESCE(SUM(orig_bytes), 0) AS total_orig_bytes,
                   COALESCE(SUM(resp_bytes), 0) AS total_resp_bytes,
                   AVG(duration) AS mean_duration, MAX(duration) AS max_duration,
                   COALESCE(AVG(CASE WHEN conn_state IN ('S0', 'REJ', 'RSTO') THEN CAST(1 AS DOUBLE)
                                     WHEN flow = 1 THEN 0.0 END), 0.0) AS failed_conn_ratio
            FROM bucketed
            GROUP BY sensor, source_host, window_start
        )
        SELECT *, CASE WHEN window_end >= max_observed_time THEN window_end
                       ELSE max_observed_time END AS feature_ready_time
        FROM grouped
    """)
    rows = db.execute("""
        SELECT sensor, source_host, window_start, window_end, max_observed_time, feature_ready_time,
               alert_count_1m, connection_count_1m, distinct_sid_count, distinct_dst_ips,
               distinct_dst_ports, total_orig_bytes, total_resp_bytes, mean_duration, max_duration,
               failed_conn_ratio
        FROM features ORDER BY sensor, window_start
    """).fetchall()
    assert rows == [
        (
            "east",
            SOURCE,
            start,
            end,
            start + 5_500_000,
            end,
            4,
            3,
            2,
            2,
            1,
            21,
            33,
            1,
            1.75,
            pytest.approx(2 / 3),
        ),
        ("east", SOURCE, end, end + minute, end, end + minute, 0, 1, 0, 1, 1, 7, 11, 0.25, 0.25, 1),
        ("west", SOURCE, start, end, start + 3_000_000, end, 1, 0, 1, 0, 0, 0, 0, None, None, 0),
    ]
    columns = [row[1] for row in db.execute("PRAGMA table_info(features)")]
    assert all("packet" not in name and "pkts" not in name for name in columns)
    available = "SELECT sensor, window_start FROM features WHERE feature_ready_time <= ? ORDER BY sensor"
    assert db.execute(available, (end - 1,)).fetchall() == []
    assert db.execute(available, (end,)).fetchall() == [("east", start), ("west", start)]


class PlanExpr(str):
    """Readable expression tree for inspecting the transform without starting Spark."""

    def alias(self, name):
        return PlanExpr(f"{self} AS {name}")

    def isin(self, *values):
        return PlanExpr(f"{self} IN {values}")

    def isNull(self):
        return PlanExpr(f"{self} IS NULL")

    def isNotNull(self):
        return PlanExpr(f"{self} IS NOT NULL")

    def otherwise(self, value):
        return PlanExpr(f"{self} ELSE {value}")

    def __invert__(self):
        return PlanExpr(f"NOT {self}")

    def __or__(self, other):
        return PlanExpr(f"{self} OR {other}")

    def __eq__(self, other):
        return PlanExpr(f"{self} = {other}")


class PlanFunctions:
    def __getattr__(self, name):
        def expression(*args):
            return PlanExpr(f"{name}({', '.join(map(str, args))})")

        return expression


def test_normalized_dataframe_plan(monkeypatch):
    functions = PlanFunctions()
    decode = MagicMock(side_effect=functions.decode)
    udf = MagicMock(return_value=decode)
    monkeypatch.setattr(silver_security, "F", functions)
    functions.udf = udf
    bronze = MagicMock()
    unknown, alert, conn = MagicMock(), MagicMock(), MagicMock()
    bronze.where.side_effect = [unknown, alert, conn]
    unknown.select.return_value.take.return_value = []
    actual = silver_security.normalized_frames(bronze)
    assert [str(call.args[0]) for call in bronze.where.call_args_list] == [
        "col(log_type) IS NULL OR NOT col(log_type) IN ('alert', 'conn')",
        "col(log_type) = alert",
        "col(log_type) = conn",
    ]
    common = "raw_timestamp event_us proto service "
    decoded_fields = (
        common + "src_addr src_port dst_addr dst_port gid sid rev action msg",
        common + "orig_h orig_p resp_h resp_p uid conn_state history duration orig_bytes resp_bytes",
    )
    for index, stream in enumerate((alert, conn)):
        decoder, schema = udf.call_args_list[index].args
        assert decoder is silver_security._decode
        assert [field.split()[0] for field in schema.split(",")] == decoded_fields[index].split()
        assert tuple(map(str, decode.call_args_list[index].args)) == (
            "content_id",
            "sensor",
            "unix_micros(ingest_ts)",
            "raw_body",
            "log_type",
        )
        assert tuple(map(str, stream.select.call_args.args)) == (
            "content_id",
            "sensor",
            "col(ingest_ts) AS observed_time",
            "decode(content_id, sensor, unix_micros(ingest_ts), raw_body, log_type) AS data",
        )
        selected = stream.select.return_value
        selected.select.assert_called_once_with("*", "data.*")
        expanded = selected.select.return_value
        expanded.drop.assert_called_once_with("data")
        event = expanded.drop.return_value.withColumn
        assert tuple(map(str, event.call_args.args)) == ("event_time", "timestamp_micros(event_us)")
        event.return_value.drop.assert_called_once_with("event_us")
        assert actual[index] is event.return_value.drop.return_value.cache.return_value


def test_minute_feature_dataframe_plan(monkeypatch):
    monkeypatch.setattr(silver_security, "F", PlanFunctions())
    alerts, connections = MagicMock(), MagicMock()
    result = silver_security.features_1m(alerts, connections)
    assert tuple(map(str, alerts.select.call_args.args)) == (
        "sensor",
        "col(src_addr) AS source_host",
        "observed_time",
        "sid",
        "lit(1) AS alert",
    )
    assert tuple(map(str, connections.select.call_args.args)) == (
        "sensor",
        "col(orig_h) AS source_host",
        "observed_time",
        "resp_h",
        "resp_p",
        "orig_bytes",
        "resp_bytes",
        "duration",
        "conn_state",
        "lit(1) AS flow",
    )
    union = alerts.select.return_value.unionByName
    union.assert_called_once_with(connections.select.return_value, allowMissingColumns=True)
    group = union.return_value.groupBy
    assert tuple(map(str, group.call_args.args)) == (
        "sensor",
        "source_host",
        "window(observed_time, 1 minute)",
    )
    agg = group.return_value.agg
    metrics = [
        "max(observed_time) AS max_observed_time",
        "count(alert) AS alert_count_1m",
        "count(flow) AS connection_count_1m",
        "countDistinct(sid) AS distinct_sid_count",
        "countDistinct(resp_h) AS distinct_dst_ips",
        "countDistinct(resp_p) AS distinct_dst_ports",
        "coalesce(sum(orig_bytes), lit(0)) AS total_orig_bytes",
        "coalesce(sum(resp_bytes), lit(0)) AS total_resp_bytes",
        "avg(duration) AS mean_duration",
        "max(duration) AS max_duration",
        "coalesce(avg(when(col(flow) IS NOT NULL, when(col(conn_state) IN ('S0', 'REJ', 'RSTO'), 1.0)"
        " ELSE 0.0)), lit(0.0)) AS failed_conn_ratio",
    ]
    assert list(map(str, agg.call_args.args)) == metrics
    projection = agg.return_value.select
    assert list(map(str, projection.call_args.args)) == [
        "sensor",
        "source_host",
        "col(window.start) AS window_start",
        "col(window.end) AS window_end",
        *(metric.rsplit(" AS ", 1)[1] for metric in metrics),
        "greatest(window.end, max_observed_time) AS feature_ready_time",
    ]
    assert result is projection.return_value


@pytest.mark.parametrize(
    ("kind", "body", "field"),
    [
        ("alert", ALERT | {"timestamp": "12/29-23:59:59.000000"}, "timestamp"),
        ("conn", {k: v for k, v in CONN.items() if k != "orig_bytes"}, "orig_bytes"),
        ("conn", CONN | {"resp_bytes": -1}, "resp_bytes"),
        ("conn", CONN | {"id.orig_h": ""}, "id.orig_h"),
        ("alert", ALERT | {"timestamp": "01/01-00:00:01.000000"}, "timestamp"),
    ],
)
def test_invalid_input_identifies_record_and_field(kind, body, field):
    with pytest.raises(ValueError, match="bad-record") as exc:
        silver_security._decode(
            "bad-record", "east", int(START.timestamp() * 1_000_000), json.dumps(body), kind
        )
    assert field in str(exc.value)


MODE = ["--mode", "silver-security"]
BEGIN = "2026-01-01T00:00:00Z"
END = "2026-01-01T00:01:00+00:00"


@pytest.mark.parametrize(
    ("args", "snapshot", "start", "end"),
    [
        ([], None, None, None),
        (["--start-time", BEGIN], None, START, None),
        (["--end-time", END], None, None, START + timedelta(minutes=1)),
        (
            ["--snapshot-id", "42", "--start-time", BEGIN, "--end-time", END],
            42,
            START,
            START + timedelta(minutes=1),
        ),
    ],
)
def test_cli_accepts_silver_options(args, snapshot, start, end):
    parsed = parse_args([*MODE, *args])
    assert (parsed.mode, parsed.snapshot_id, parsed.start_time, parsed.end_time) == (
        "silver-security",
        snapshot,
        start,
        end,
    )


@pytest.mark.parametrize(
    "args",
    [
        ["--topic", "security_events"],
        ["--bootstrap-servers", "kafka:9092"],
        ["--checkpoint", "hdfs://namenode/checkpoint"],
        ["--output", "hdfs://namenode/output"],
        ["--snapshot-id", "0"],
        ["--snapshot-id", str(2**63)],
        ["--start-time", "2026-01-01T00:00:01Z"],
        ["--end-time", "2026-01-01T00:00:00.000001Z"],
        ["--start-time", "2026-01-01T00:00:00"],
        ["--end-time", "2026-01-01T00:00:00+09:00"],
        ["--start-time", END, "--end-time", BEGIN],
        ["--start-time", BEGIN, "--end-time", BEGIN],
    ],
)
def test_cli_rejects_invalid_silver_options(args):
    with pytest.raises(SystemExit) as exc:
        parse_args([*MODE, *args])
    assert exc.value.code == 2


def test_cli_dispatches_silver_under_warehouse_lock(monkeypatch):
    from pyspark.sql import SparkSession

    spark = MagicMock()
    monkeypatch.setattr(SparkSession.Builder, "getOrCreate", lambda self: spark)
    monkeypatch.setattr(sys, "argv", ["bronze_yarn.py", *MODE, "--snapshot-id", "42"])
    lock = MagicMock()
    monkeypatch.setattr(bronze_yarn, "writer_lock", lambda session: lock)

    def publish(session, args):
        assert session is spark
        assert args.snapshot_id == 42
        lock.__enter__.assert_called_once()
        lock.__exit__.assert_not_called()

    publication = MagicMock(side_effect=publish)
    monkeypatch.setattr(bronze_yarn, "publish_security", publication)
    bronze_yarn.main()
    publication.assert_called_once()
    lock.__exit__.assert_called_once()
    spark.stop.assert_called_once()


@pytest.mark.parametrize(
    ("observed", "delay"),
    [
        (datetime(2026, 6, 4, 12, 30, 10, 333333, tzinfo=UTC), timedelta(seconds=2, microseconds=125)),
        (datetime(2026, 6, 5, 12, 30, 10, 333333, tzinfo=UTC), timedelta(days=1)),
    ],
)
def test_alert_same_year_and_inclusive_delivery_limit(observed, delay):
    event = observed - delay
    timestamp = event.strftime("%m/%d-%H:%M:%S.%f")
    epoch = datetime(1970, 1, 1, tzinfo=UTC)
    microsecond = timedelta(microseconds=1)
    observed_us = (observed - epoch) // microsecond
    raw = json.dumps(ALERT | {"timestamp": timestamp})
    decoded = silver_security._decode("same-year", "east", observed_us, raw, "alert")
    assert decoded[:2] == (timestamp, (event - epoch) // microsecond)
    if delay == timedelta(days=1):
        with pytest.raises(ValueError, match="same-year.*timestamp"):
            silver_security._decode("same-year", "east", observed_us + 1, raw, "alert")
