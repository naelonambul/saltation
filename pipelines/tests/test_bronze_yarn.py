import json
from types import SimpleNamespace
from unittest.mock import MagicMock

import pytest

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
    monkeypatch.setattr("pyspark.sql.functions.udf", MagicMock())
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
    batch.sparkSession.sql.return_value.first.side_effect = [None, object()]
    merge_batch(batch, 1)
    statement = " ".join(batch.sparkSession.sql.call_args.args[0].split())
    assert "PARTITION BY event_id ORDER BY `partition`, `offset`" in statement
    assert "WHERE event_rank = 1" in statement
    assert statement.endswith("ON target.event_id = source.event_id WHEN NOT MATCHED THEN INSERT *")
    batch.sparkSession.sql.return_value.collect.assert_called_once()
    batch.sparkSession.catalog.dropTempView.assert_called_once_with("bronze_kafka_batch")
    events.unpersist.assert_called_once()


def test_replay_skips_iceberg_commit_when_every_event_is_present(projected_batch):
    batch, events = projected_batch
    events.where.return_value.select.return_value.first.return_value = None
    batch.sparkSession.sql.return_value.first.return_value = None
    merge_batch(batch, 1)
    assert batch.sparkSession.sql.call_count == 2
    assert "LEFT ANTI JOIN" in batch.sparkSession.sql.call_args.args[0]
    batch.sparkSession.sql.return_value.collect.assert_not_called()
    batch.sparkSession.catalog.dropTempView.assert_called_once_with("bronze_kafka_batch")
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
