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
    db.execute("CREATE TEMP VIEW features AS " + silver_security.feature_sql("alerts", "connections"))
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
