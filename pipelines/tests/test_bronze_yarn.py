import json
import re
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

from saltation_pipelines import bronze_yarn
from saltation_pipelines.bronze_yarn import (
    TABLE,
    ingest,
    merge_batch,
    parse_args,
    parse_envelope,
    project_envelope,
    read_snapshot,
)

EVENT_ID = "01JZ0000000000000000000000"
CHECKPOINT = "hdfs://namenode:8020/saltation/checkpoints/bronze"
OUTPUT = "hdfs://namenode:8020/saltation/readback/123"
INGRESS_ARGS = ["--bootstrap-servers", "kafka1:9092", "--topic", "bank_events", "--checkpoint", CHECKPOINT]


@pytest.fixture
def event():
    return {
        "schema": "saltation.log/1",
        "event_id": EVENT_ID,
        "event_type": "login.failed",
        "occurred_at": "2026-01-03T09:12:44.120+09:00",
        "recorded_at": "2026-11-12T03:00:01.004Z",
        "request_id": EVENT_ID,
        "session_id": None,
        "device_id": "device-1",
        "customer_no": None,
        "account_no": None,
        "channel": "MOBILE",
        "listener": "generator",
        "ip": None,
        "region": "KR-11",
        "outcome": "rejected",
        "rsp_code": "O0001",
        "bank_rsp_code": None,
        "human": False,
        "payload": {"reason": "실패", "attempt": 2},
    }


def test_envelope_retains_exact_raw_and_exposes_bronze_columns(event):
    raw = json.dumps(event, ensure_ascii=False, indent=2) + "\n"
    projected = project_envelope(raw.encode("utf-8"))
    assert projected == {
        "schema": "saltation.log/1",
        "event_id": EVENT_ID,
        "event_type": "login.failed",
        "occurred_at": event["occurred_at"],
        "recorded_at": event["recorded_at"],
        "request_id": EVENT_ID,
        "session_id": None,
        "channel": "MOBILE",
        "payload": projected["payload"],
        "raw_json": raw,
    }
    assert json.loads(projected["payload"]) == event["payload"]


@pytest.mark.parametrize(
    ("reason", "domain", "kind", "status", "outcome", "rejection"),
    [
        ("LOAN_DISBURSEMENT", "extended_loan", "credit", "DONE", "completed", None),
        ("SAVINGS_CONTRIBUTION", "savings", "debit", "DONE", "completed", None),
        ("INSURANCE_PREMIUM", "insurance", "debit", "REJECTED", "rejected", "INSUFFICIENT_BALANCE"),
    ],
)
def test_parse_product_movement(event, reason, domain, kind, status, outcome, rejection):
    account = "110123456789"
    payload = {
        "version": 1,
        "status": status,
        "rejection_reason": rejection,
        "transfer_id": 42 if status == "DONE" else None,
        "kind": kind,
        "reason": reason,
        "amount": 500000,
        "source_account_no": account if kind == "debit" else None,
        "target_account_no": account if kind == "credit" else None,
        "balances_after": {account: 100000},
        "product_domain": domain,
        "product_ref": "contract-1",
        "idempotency_key": "movement-1",
        "occurred_at": event["occurred_at"],
    }
    event.update(event_type="product.movement", channel="PRODUCT", outcome=outcome, payload=payload)
    raw = json.dumps(event, indent=2) + "\n"
    parsed = parse_envelope(raw.encode())
    assert parsed["event_type"] == "product.movement"
    assert parsed["channel"] == "PRODUCT"
    assert parsed["raw_json"] == raw
    assert json.loads(parsed["raw_json"])["outcome"] == outcome
    assert json.loads(parsed["payload"]) == payload


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("schema", "saltation.log/2"),
        ("event_id", "wrong"),
        ("_id", "different"),
        ("event_type", "bad-type"),
        ("occurred_at", "2026-02-30T09:12:44+09:00"),
        ("recorded_at", "2026-01-03T09:12:44"),
        ("request_id", 12),
        ("request_id", None),
        ("channel", "SYSTEM"),
        ("event_type", "request.completed"),
        ("channel", "mobile"),
        ("listener", "internal"),
        ("human", 0),
        ("payload", []),
        ("payload", {"number": float("nan")}),
        ("unknown_field", None),
    ],
)
def test_rejects_invalid_envelope_fields(event, field, value):
    event[field] = value
    assert set(project_envelope(json.dumps(event).encode())) == {"error"}


@pytest.mark.parametrize("value", [None, b"\xff", b"{", b"[]", b"{}"])
def test_rejects_bad_kafka_values(value):
    assert set(project_envelope(value)) == {"error"}


def test_rejects_missing_nullable_field_and_duplicate_keys(event):
    del event["session_id"]
    assert set(project_envelope(json.dumps(event).encode())) == {"error"}
    event["session_id"] = None
    duplicate = json.dumps(event).replace('"human":', '"human": true, "human":')
    assert set(project_envelope(duplicate.encode())) == {"error"}


@pytest.fixture
def projected_batch(monkeypatch):
    for symbol in ("udf", "col", "count_distinct", "row_number"):
        monkeypatch.setattr(f"pyspark.sql.functions.{symbol}", MagicMock())
    from pyspark.sql import functions as F

    F.col.return_value.__gt__.return_value = MagicMock()
    F.col.return_value.__eq__.return_value = MagicMock()
    monkeypatch.setattr("pyspark.sql.Window.partitionBy", MagicMock())
    batch = MagicMock()
    return batch, batch.select.return_value.select.return_value.persist.return_value


def test_invalid_record_aborts_batch_before_merge(projected_batch):
    batch, events = projected_batch
    events.where.return_value.select.return_value.first.return_value = SimpleNamespace(
        partition=0, offset=4, error="invalid JSON"
    )
    with pytest.raises(ValueError, match="batch 1, Kafka partition 0, offset 4"):
        merge_batch(batch, 1)
    events.createOrReplaceTempView.assert_not_called()
    batch.sparkSession.sql.assert_not_called()
    events.unpersist.assert_called_once()


def test_merge_uses_stable_kafka_position_and_leaves_existing_events_immutable(projected_batch):
    batch, events = projected_batch
    events.where.return_value.select.return_value.first.return_value = None
    from pyspark.sql import Window
    from pyspark.sql import functions as F

    grouped = events.groupBy.return_value.agg.return_value.where.return_value.select.return_value
    grouped.union.return_value.first.return_value = None
    merge_batch(batch, 1)
    statement = " ".join(batch.sparkSession.sql.call_args.args[0].split())
    Window.partitionBy.assert_called_once_with("event_id")
    Window.partitionBy.return_value.orderBy.assert_called_once_with("partition", "offset")
    ranked = events.withColumn.return_value
    F.col.return_value.__eq__.assert_called_once_with(1)
    ranked.where.assert_called_once_with(F.col.return_value.__eq__.return_value)
    selected = ranked.where.return_value.drop.return_value.select
    selected.assert_called_once_with(*bronze_yarn.COLUMNS)
    selected.return_value.createOrReplaceTempView.assert_called_once_with("bronze_kafka_batch")
    assert statement.endswith("ON target.event_id = source.event_id WHEN NOT MATCHED THEN INSERT *")
    batch.sparkSession.sql.return_value.collect.assert_called_once()
    batch.sparkSession.catalog.dropTempView.assert_called_once_with("bronze_kafka_batch")
    events.unpersist.assert_called_once()


def test_replay_skips_iceberg_commit_when_every_event_is_present(projected_batch):
    batch, events = projected_batch
    events.where.return_value.select.return_value.first.return_value = None
    grouped = events.groupBy.return_value.agg.return_value.where.return_value.select.return_value
    grouped.union.return_value.first.return_value = None
    events.join.return_value.first.return_value = None
    merge_batch(batch, 1)
    target = batch.sparkSession.table.return_value.select.return_value
    events.join.assert_called_with(target, "event_id", "left_anti")
    batch.sparkSession.sql.assert_not_called()
    events.unpersist.assert_called_once()


@pytest.mark.parametrize("snapshot_id", [None, 123])
def test_ingest_awaits_available_now_then_reads_current_main_snapshot(snapshot_id):
    spark = MagicMock()
    source = spark.readStream.format.return_value
    source.option.return_value = source
    writer = source.load.return_value.select.return_value.writeStream
    writer.trigger.return_value = writer
    writer.option.return_value = writer
    writer.foreachBatch.return_value = writer
    query = writer.start.return_value
    marker_query = f"SELECT snapshot_id FROM {TABLE}.refs WHERE name = 'main'"

    def sql(statement):
        result = MagicMock()
        if statement == marker_query:
            query.awaitTermination.assert_called_once()
            result.first.return_value = (
                None if snapshot_id is None else SimpleNamespace(snapshot_id=snapshot_id)
            )
        return result

    spark.sql.side_effect = sql
    assert ingest(spark, "kafka1:9092", "bank_events", CHECKPOINT) == snapshot_id
    spark.readStream.format.assert_called_once_with("kafka")
    assert [call.args for call in source.option.call_args_list] == [
        ("kafka.bootstrap.servers", "kafka1:9092"),
        ("subscribe", "bank_events"),
        ("startingOffsets", "earliest"),
        ("failOnDataLoss", "true"),
    ]
    writer.trigger.assert_called_once_with(availableNow=True)
    writer.option.assert_called_once_with("checkpointLocation", CHECKPOINT)
    writer.foreachBatch.assert_called_once_with(merge_batch)
    query.awaitTermination.assert_called_once()
    spark.sql.assert_called_with(marker_query)


def test_export_reads_requested_snapshot_and_writes_json_lines():
    spark = MagicMock()
    read_snapshot(spark, 123, OUTPUT)
    spark.sql.assert_called_once_with(f"SELECT * FROM {TABLE} VERSION AS OF 123")
    writer = spark.sql.return_value.write
    writer.mode.assert_called_once_with("errorifexists")
    writer.mode.return_value.option.assert_called_once_with("ignoreNullFields", "false")
    writer.mode.return_value.option.return_value.json.assert_called_once_with(OUTPUT)


def test_cli_accepts_ingress_and_snapshot_export():
    assert parse_args(INGRESS_ARGS).checkpoint == CHECKPOINT
    export = parse_args(["--snapshot-id", "123", "--output", OUTPUT])
    assert (export.snapshot_id, export.output) == (123, OUTPUT)


@pytest.mark.parametrize(
    "argv",
    [
        [],
        [*INGRESS_ARGS, "--topic", "bank_events,another_topic"],
        [*INGRESS_ARGS[:-1], "/local/checkpoint"],
        [*INGRESS_ARGS, "--snapshot-id", "123", "--output", OUTPUT],
        ["--snapshot-id", "123"],
        ["--snapshot-id", "0", "--output", OUTPUT],
        ["--snapshot-id", str(2**63), "--output", OUTPUT],
        ["--snapshot-id", "invalid", "--output", OUTPUT],
        ["--snapshot-id", "123", "--output", "hdfs:///missing-authority"],
        ["--snapshot-id", "123", "--output", "hdfs://[invalid/path"],
    ],
)
def test_cli_rejects_incomplete_or_invalid_modes(argv):
    with pytest.raises(SystemExit) as error:
        parse_args(argv)
    assert error.value.code == 2


def otlp_attributes(labels):
    return [{"key": key, "value": {"stringValue": value}} for key, value in labels.items()]


def otlp_record(body, **labels):
    return {"body": {"stringValue": body}, "attributes": otlp_attributes(labels)}


def otlp_resource(*scopes, **labels):
    return {
        "resource": {"attributes": otlp_attributes(labels)},
        "scopeLogs": [{"scope": {}, "logRecords": records} for records in scopes],
    }


def decode_resources(*resources, offset=983):
    value = json.dumps({"resourceLogs": resources}).encode()
    return bronze_yarn.unpack_security(value, "security_events", 17, offset)


def test_security_unpacks_mixed_streams_and_preserves_attribute_provenance():
    alert = (
        '{ "timestamp":"12/05-22:43:26.583794", "proto":"TCP", "src_addr":"192.168.160.3",'
        ' "src_port":58882, "dst_addr":"192.168.160.2", "dst_port":8080, "gid":1,'
        ' "sid":1000002, "rev":1, "msg":"probe", "action":"allow", "service":"unknown" }'
    )
    conn = json.dumps(
        {
            "ts": 123,
            "uid": "abc",
            "id.orig_h": "192.168.160.3",
            "id.orig_p": 58882,
            "id.resp_h": "192.168.160.2",
            "id.resp_p": 8080,
            "proto": "tcp",
            "service": "http",
            "duration": 1,
            "orig_bytes": 45,
            "resp_bytes": 90,
            "conn_state": "SF",
        }
    )
    record = otlp_record(alert, job="snort", log_type="alert", **{"log.file.name": "alert.txt"})
    connection = otlp_record(conn, log_type="conn")
    resource = otlp_resource([record, record], [connection], job="snort", sensor="oci-bank")
    other = otlp_resource([otlp_record(conn, job="snort", log_type="conn", sensor="other")])
    rows = decode_resources(resource, other)
    assert [(r["resource_index"], r["scope_index"], r["record_index"]) for r in rows] == [
        (0, 0, 0),
        (0, 0, 1),
        (0, 1, 0),
        (1, 0, 0),
    ]
    assert [(r["job"], r["log_type"], r["sensor"], r["raw_body"]) for r in rows] == [
        ("snort", "alert", "oci-bank", alert),
        ("snort", "alert", "oci-bank", alert),
        ("snort", "conn", "oci-bank", conn),
        ("snort", "conn", "other", conn),
    ]
    resource_attrs = json.loads(rows[0]["resource_attributes"])
    record_attrs = json.loads(rows[0]["record_attributes"])
    assert "oci-bank" in json.dumps(resource_attrs) and "alert.txt" not in json.dumps(resource_attrs)
    assert "alert.txt" in json.dumps(record_attrs) and "oci-bank" not in json.dumps(record_attrs)
    assert rows[0]["content_id"] == rows[1]["content_id"]


@pytest.mark.parametrize("label", ["job", "sensor", "log_type"])
@pytest.mark.parametrize("conflict", [True, False], ids=["conflict", "missing"])
def test_security_requires_consistent_labels(label, conflict):
    labels = {"job": "snort", "sensor": "oci-bank", "log_type": "alert"}
    labels.pop(label)
    record = otlp_record('{"proto":"TCP"}', **({label: "different"} if conflict else {}))
    if conflict:
        labels[label] = {"job": "snort", "sensor": "oci-bank", "log_type": "alert"}[label]
    with pytest.raises(ValueError):
        decode_resources(otlp_resource([record], **labels))


@pytest.mark.parametrize(
    ("stream", "bad_body"),
    [
        ("alert", '{"uid":"private-marker"}'),
        ("conn", '{"msg":"private-marker"}'),
        ("alert", '{"msg":"private-marker"'),
    ],
)
def test_security_rejects_malformed_sibling_with_redacted_location(stream, bad_body):
    valid = otlp_record('{"proto":"TCP"}')
    resource = otlp_resource(
        [valid], [valid, valid, otlp_record(bad_body)], job="snort", sensor="oci-bank", log_type=stream
    )
    with pytest.raises(ValueError) as exc:
        decode_resources(otlp_resource([valid], job="snort", sensor="oci-bank", log_type=stream), resource)
    message = str(exc.value)
    assert "private-marker" not in message
    assert "security_events" in message
    for name, value in [("partition", 17), ("offset", 983), ("resource", 1), ("scope", 1), ("record", 2)]:
        assert re.search(rf"{name}(?:_index|Logs|Records)?\W*{value}\b", message, re.I)


@pytest.mark.parametrize("value", [b"{", b"[]", b"{}", b'{"resourceLogs":[null]}'])
def test_security_rejects_invalid_envelope(value):
    with pytest.raises(ValueError):
        bronze_yarn.unpack_security(value, "security_events", 17, 983)


def test_security_identity_uses_exact_body_and_resolved_labels_across_offsets():
    body = '{"proto":"TCP"}'

    def identity(raw=body, stream="alert", sensor="oci-bank", offset=983):
        resource = otlp_resource([otlp_record(raw, sensor=sensor)], job="snort", log_type=stream)
        return decode_resources(resource, offset=offset)[0]["content_id"]

    original = identity()
    assert re.fullmatch("[0-9a-fA-F]{64}", original)
    assert original == identity(offset=984)
    assert len({original, identity(raw=body + " "), identity(stream="conn"), identity(sensor="other")}) == 4


def test_security_merge_orders_duplicates_and_only_inserts_unseen(monkeypatch):
    from pyspark.sql import Window
    from pyspark.sql import functions as F

    monkeypatch.setattr("pyspark.sql.Window.partitionBy", MagicMock())
    for symbol in ("udf", "explode", "row_number", "col", "current_timestamp"):
        monkeypatch.setattr(f"pyspark.sql.functions.{symbol}", MagicMock())
    F.col.return_value.__eq__.return_value = MagicMock()
    monkeypatch.setattr("pyspark.sql.types.StructType.fromDDL", MagicMock())
    monkeypatch.setattr("pyspark.sql.types.ArrayType", MagicMock())
    batch = MagicMock()
    events = batch.select.return_value.select.return_value.persist.return_value
    bronze_yarn.merge_security_batch(batch, 1)
    sql = " ".join(batch.sparkSession.sql.call_args.args[0].split())
    Window.partitionBy.assert_called_once_with("content_id")
    Window.partitionBy.return_value.orderBy.assert_called_once_with(
        "topic", "partition", "offset", "resource_index", "scope_index", "record_index"
    )
    ranked = events.withColumn.return_value
    F.col.return_value.__eq__.assert_called_once_with(1)
    ranked.where.assert_called_once_with(F.col.return_value.__eq__.return_value)
    source = ranked.where.return_value.drop.return_value.select.return_value
    source.createOrReplaceTempView.assert_called_once_with("bronze_security_batch")
    assert sql.endswith("ON target.content_id = source.content_id WHEN NOT MATCHED THEN INSERT *")
    events.count.assert_called_once()
    events.unpersist.assert_called_once()


def test_security_requires_separate_hdfs_checkpoint():
    argv = [*INGRESS_ARGS, "--mode", "security", "--topic", "security_events"]
    with pytest.raises(SystemExit):
        parse_args(argv)
    assert parse_args([*argv, "--checkpoint", CHECKPOINT + "-security"]).mode == "security"


def test_security_rejects_malformed_nonlabel_attribute():
    record = otlp_record('{"proto":"TCP"}', job="snort", log_type="alert", sensor="oci-bank")
    record["attributes"].append({"key": "log.file.path", "value": {}})
    with pytest.raises(ValueError, match="record_index=0"):
        decode_resources(otlp_resource([record]))


@pytest.mark.parametrize(("marked", "entries"), [(False, ["offsets"]), (False, []), (True, ["offsets"])])
def test_security_checkpoint_ownership(marked, entries):
    spark = MagicMock()
    path = spark.sparkContext._jvm.org.apache.hadoop.fs.Path.return_value
    fs = path.getFileSystem.return_value
    fs.exists.return_value = marked
    fs.listStatus.return_value = entries
    if entries and not marked:
        with pytest.raises(ValueError, match="security checkpoint"):
            bronze_yarn.claim_security_checkpoint(spark, CHECKPOINT)
        fs.create.assert_not_called()
    else:
        bronze_yarn.claim_security_checkpoint(spark, CHECKPOINT)
        assert fs.create.call_count == int(not marked)
