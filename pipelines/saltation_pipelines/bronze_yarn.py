from __future__ import annotations

import argparse
import hashlib
import json
import os
import posixpath
import re
from contextlib import contextmanager
from datetime import datetime, timezone
from typing import TYPE_CHECKING
from urllib.parse import urlsplit
from uuid import uuid4

if TYPE_CHECKING:
    from collections.abc import Iterator

    from pyspark.sql import DataFrame, SparkSession

TABLE = "lake.bronze.raw_bank_events"
COLUMNS = (
    "schema",
    "event_id",
    "event_type",
    "occurred_at",
    "recorded_at",
    "request_id",
    "session_id",
    "channel",
    "payload",
    "raw_json",
)
REQUIRED_STRINGS = {"schema", "event_id", "event_type", "occurred_at", "recorded_at", "channel", "outcome"}
NULLABLE_STRINGS = {
    "request_id",
    "session_id",
    "device_id",
    "customer_no",
    "account_no",
    "listener",
    "ip",
    "region",
    "rsp_code",
    "bank_rsp_code",
}
REQUIRED_FIELDS = REQUIRED_STRINGS | NULLABLE_STRINGS | {"human", "payload"}
ULID = re.compile(r"[0-9A-HJKMNP-TV-Z]{26}")
DATE_TIME = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}"
    r"(?:\.[0-9]+)?(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])"
)


def unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    value: dict[str, object] = {}
    for key, item in pairs:
        if key in value:
            raise ValueError("duplicate JSON field")
        value[key] = item
    return value


def reject_constant(_: str) -> None:
    raise ValueError("non-JSON numeric constant")


def parse_envelope(value: bytes | None) -> dict[str, str | None]:
    if value is None:
        raise ValueError("Kafka value is null")
    raw = value.decode("utf-8")
    try:
        event = json.loads(raw, object_pairs_hook=unique_object, parse_constant=reject_constant)
    except (ValueError, RecursionError):
        raise ValueError("invalid JSON") from None
    if not isinstance(event, dict) or not REQUIRED_FIELDS <= event.keys() <= REQUIRED_FIELDS | {"_id"}:
        raise ValueError("unexpected envelope fields")
    if any(not isinstance(event[field], str) for field in REQUIRED_STRINGS):
        raise ValueError("invalid required string field")
    if any(event[field] is not None and not isinstance(event[field], str) for field in NULLABLE_STRINGS):
        raise ValueError("invalid nullable string field")
    if event["schema"] != "saltation.log/1":
        raise ValueError("unsupported envelope schema")
    if not ULID.fullmatch(event["event_id"]) or event.get("_id", event["event_id"]) != event["event_id"]:
        raise ValueError("invalid event_id or _id")
    if event["request_id"] is not None and not ULID.fullmatch(event["request_id"]):
        raise ValueError("invalid request_id")
    if not re.fullmatch(r"[a-z_]+(?:\.[a-z_]+)*", event["event_type"]):
        raise ValueError("invalid event_type")
    if not re.fullmatch(r"[A-Z_]+", event["channel"]) or event["listener"] not in (
        None,
        "public",
        "generator",
    ):
        raise ValueError("invalid channel or listener")
    if event["channel"] == "SYSTEM":
        if event["request_id"] is not None or event["listener"] is not None:
            raise ValueError("system event has request context")
    elif event["request_id"] is None or event["listener"] is None:
        raise ValueError("request event is missing request context")
    for field in ("occurred_at", "recorded_at"):
        if not DATE_TIME.fullmatch(event[field]):
            raise ValueError(f"invalid {field}")
        try:
            datetime.fromisoformat(event[field].upper().replace("Z", "+00:00"))
        except ValueError:
            raise ValueError(f"invalid {field}") from None
    if not isinstance(event["human"], bool) or not isinstance(event["payload"], dict):
        raise ValueError("invalid human or payload")
    if event["event_type"] == "request.completed":
        payload = event["payload"]
        if (
            not isinstance(payload.get("endpoint"), str)
            or not isinstance(payload.get("method"), str)
            or type(payload.get("http_status")) is not int
            or type(payload.get("duration_ms")) is not int
        ):
            raise ValueError("invalid request.completed payload")
    event["payload"] = json.dumps(event["payload"], separators=(",", ":"), allow_nan=False)
    event["raw_json"] = raw
    return {column: event[column] for column in COLUMNS}


def project_envelope(value: bytes | None) -> dict[str, str | None]:
    try:
        return parse_envelope(value)
    except UnicodeDecodeError:
        return {"error": "invalid UTF-8"}
    except (ValueError, RecursionError) as error:
        return {"error": str(error)}


SECURITY_FIELDS = {
    "alert": {
        "timestamp",
        "proto",
        "src_addr",
        "src_port",
        "dst_addr",
        "dst_port",
        "gid",
        "sid",
        "rev",
        "msg",
        "action",
        "service",
    },
    "conn": {
        "ts",
        "uid",
        "id.orig_h",
        "id.orig_p",
        "id.resp_h",
        "id.resp_p",
        "proto",
        "service",
        "duration",
        "orig_bytes",
        "resp_bytes",
        "conn_state",
    },
}


def unpack_security(value, topic, partition, offset):
    def parse(raw):
        return json.loads(raw, object_pairs_hook=unique_object, parse_constant=reject_constant)

    def array(items):
        if not isinstance(items, list):
            raise ValueError
        return items

    def validate_value(attr):
        if not isinstance(attr, dict) or len(attr) != 1:
            raise ValueError
        kind, item = next(iter(attr.items()))
        if kind == "arrayValue":
            for member in array(item.get("values", [])):
                validate_value(member)
        elif kind == "kvlistValue":
            validate_pairs(array(item.get("values", [])))
        elif kind in ("stringValue", "bytesValue"):
            if not isinstance(item, str):
                raise ValueError
        elif kind == "boolValue":
            if type(item) is not bool:
                raise ValueError
        elif kind == "intValue":
            if type(item) is not int and not (isinstance(item, str) and re.fullmatch(r"-?[0-9]+", item)):
                raise ValueError
        elif kind == "doubleValue":
            if type(item) not in (float, int) and item not in ("NaN", "Infinity", "-Infinity"):
                raise ValueError
        else:
            raise ValueError

    def validate_pairs(items):
        seen = set()
        for item in items:
            key = item["key"]
            if not isinstance(key, str) or key in seen:
                raise ValueError
            seen.add(key)
            validate_value(item["value"])

    def attributes(container):
        items = array(container.get("attributes", []))
        validate_pairs(items)
        labels = {}
        for item in items:
            key = item["key"]
            attr = item["value"]
            if key in ("job", "log_type", "sensor"):
                label = attr["stringValue"]
                if len(attr) != 1 or not isinstance(label, str) or not label.strip():
                    raise ValueError
                label.encode("utf-8")
                labels[key] = label
        return json.dumps(items, separators=(",", ":")), labels

    rows = []
    resource_index = scope_index = record_index = None
    try:
        if isinstance(value, (bytes, bytearray)):
            value = value.decode("utf-8")
        envelope = parse(value)
        for resource_index, resource in enumerate(array(envelope["resourceLogs"])):
            scope_index = record_index = None
            resource_attrs, resource_labels = attributes(resource.get("resource", {}))
            for scope_index, scope in enumerate(array(resource["scopeLogs"])):
                record_index = None
                for record_index, record in enumerate(array(scope["logRecords"])):
                    record_attrs, record_labels = attributes(record)
                    if any(resource_labels.get(k, v) != v for k, v in record_labels.items()):
                        raise ValueError
                    labels = resource_labels | record_labels
                    job, stream, sensor = (labels[k] for k in ("job", "log_type", "sensor"))
                    body = record["body"]["stringValue"]
                    if not isinstance(body, str) or len(record["body"]) != 1:
                        raise ValueError
                    body.encode("utf-8")
                    event = parse(body)
                    if not isinstance(event, dict) or not event.keys() <= SECURITY_FIELDS[stream]:
                        raise ValueError
                    identity = json.dumps(["v1", job, stream, sensor, body], separators=(",", ":"))
                    rows.append(
                        {
                            **labels,
                            "resource_attributes": resource_attrs,
                            "record_attributes": record_attrs,
                            "raw_body": body,
                            "content_id": hashlib.sha256(identity.encode("utf-8")).hexdigest(),
                            "resource_index": resource_index,
                            "scope_index": scope_index,
                            "record_index": record_index,
                        }
                    )
    except (ValueError, TypeError, KeyError, AttributeError, RecursionError):
        raise ValueError(
            f"Invalid security event topic={topic} partition={partition} offset={offset} "
            f"resource_index={resource_index} scope_index={scope_index} record_index={record_index}"
        ) from None
    return rows


def first_by_position(events: DataFrame, key: str, *position: str) -> DataFrame:
    from pyspark.sql import Window
    from pyspark.sql import functions as F

    order = Window.partitionBy(key).orderBy(*position)
    ranked = events.withColumn("event_rank", F.row_number().over(order))
    return ranked.where(F.col("event_rank") == 1).drop("event_rank")


def merge_batch(batch: DataFrame, batch_id: int) -> None:
    from pyspark.sql import functions as F

    schema = ", ".join(f"{column} STRING" for column in (*COLUMNS, "error"))
    project = F.udf(project_envelope, schema)
    events = batch.select("partition", "offset", project("value").alias("event"))
    events = events.select("partition", "offset", "event.*").persist()
    try:
        invalid = events.where(F.col("error").isNotNull()).select("partition", "offset", "error").first()
        if invalid is not None:
            raise ValueError(
                f"Invalid Bronze envelope in batch {batch_id}, Kafka partition {invalid.partition}, "
                f"offset {invalid.offset}: {invalid.error}"
            )

        spark = batch.sparkSession
        target = spark.table(TABLE).select("event_id", F.col("raw_json").alias("stored_json"))
        within_batch = (
            events.groupBy("event_id")
            .agg(F.count_distinct("raw_json").alias("versions"))
            .where(F.col("versions") > 1)
            .select("event_id")
        )
        stored = (
            events.join(target, "event_id")
            .where(~F.col("raw_json").eqNullSafe(F.col("stored_json")))
            .select("event_id")
        )
        conflict = within_batch.union(stored).first()
        if conflict is not None:
            raise ValueError(f"conflicting raw JSON for Bronze event {conflict.event_id} in batch {batch_id}")
        if events.join(target, "event_id", "left_anti").first() is None:
            return

        source = first_by_position(events, "event_id", "partition", "offset").select(*COLUMNS)
        source.createOrReplaceTempView("bronze_kafka_batch")
        try:
            spark.sql(f"""
                MERGE INTO {TABLE} AS target USING bronze_kafka_batch AS source
                ON target.event_id = source.event_id
                WHEN NOT MATCHED THEN INSERT *
            """).collect()
        finally:
            spark.catalog.dropTempView("bronze_kafka_batch")
    finally:
        events.unpersist()


SECURITY_TABLE = "lake.bronze.raw_security_events"
SECURITY_SCHEMA = (
    "resource_attributes STRING, record_attributes STRING, job STRING, log_type STRING, "
    "sensor STRING, raw_body STRING, content_id STRING, resource_index INT, scope_index INT, record_index INT"
)
SECURITY_PROVENANCE = (
    "topic STRING, `partition` INT, `offset` BIGINT, timestamp TIMESTAMP, ingest_ts TIMESTAMP"
)


def merge_security_batch(batch: DataFrame, batch_id: int) -> None:
    from pyspark.sql import functions as F
    from pyspark.sql.types import ArrayType, StructType

    fields = StructType.fromDDL(SECURITY_SCHEMA)
    unpack = F.udf(unpack_security, ArrayType(fields, containsNull=False))
    events = (
        batch.select(
            "topic",
            "partition",
            "offset",
            "timestamp",
            F.explode(unpack("value", "topic", "partition", "offset")).alias("event"),
        )
        .select("topic", "partition", "offset", "timestamp", "event.*")
        .persist()
    )
    try:
        events.count()
        source = first_by_position(
            events,
            "content_id",
            "topic",
            "partition",
            "offset",
            "resource_index",
            "scope_index",
            "record_index",
        ).select(
            *fields.fieldNames(),
            "topic",
            "partition",
            "offset",
            "timestamp",
            F.current_timestamp().alias("ingest_ts"),
        )
        source.createOrReplaceTempView("bronze_security_batch")
        try:
            batch.sparkSession.sql(f"""
                MERGE INTO {SECURITY_TABLE} AS target USING bronze_security_batch AS source
                ON target.content_id = source.content_id
                WHEN NOT MATCHED THEN INSERT *
            """).collect()
        finally:
            batch.sparkSession.catalog.dropTempView("bronze_security_batch")
    finally:
        events.unpersist()


def claim_security_checkpoint(spark: SparkSession, checkpoint: str) -> None:
    context = spark.sparkContext
    path = context._jvm.org.apache.hadoop.fs.Path(checkpoint)
    marker = context._jvm.org.apache.hadoop.fs.Path(path, "_saltation_security_v1")
    fs = path.getFileSystem(context._jsc.hadoopConfiguration())
    if fs.exists(marker):
        return
    fs.mkdirs(path)
    if fs.listStatus(path):
        raise ValueError("security ingestion requires an empty or existing security checkpoint")
    fs.create(marker, False).close()


def ingest(
    spark: SparkSession, bootstrap_servers: str, topic: str, checkpoint: str, mode: str = "bank"
) -> int | None:
    security = mode == "security"
    if security:
        claim_security_checkpoint(spark, checkpoint)
    table = SECURITY_TABLE if security else TABLE
    spark.sql("CREATE NAMESPACE IF NOT EXISTS lake.bronze").collect()
    columns = (
        f"{SECURITY_SCHEMA}, {SECURITY_PROVENANCE}"
        if security
        else ", ".join(f"{column} STRING" for column in COLUMNS)
    )
    spark.sql(f"CREATE TABLE IF NOT EXISTS {table} ({columns}) USING iceberg").collect()
    reader = (
        spark.readStream.format("kafka")
        .option("kafka.bootstrap.servers", bootstrap_servers)
        .option("subscribe", topic)
        .option("startingOffsets", "earliest")
        .option("failOnDataLoss", "true")
    )
    if security:
        reader = reader.option("maxOffsetsPerTrigger", 100)
    provenance = ("topic", "timestamp") if security else ()
    events = reader.load().select("partition", "offset", "value", *provenance)
    query = (
        events.writeStream.trigger(availableNow=True)
        .option("checkpointLocation", checkpoint)
        .foreachBatch(merge_security_batch if security else merge_batch)
        .start()
    )
    query.awaitTermination()
    spark.catalog.refreshTable(table)
    current = spark.sql(f"SELECT snapshot_id FROM {table}.refs WHERE name = 'main'").first()
    return None if current is None else current.snapshot_id


def read_snapshot(spark: SparkSession, snapshot_id: int, output: str) -> None:
    rows = spark.sql(f"SELECT * FROM {TABLE} VERSION AS OF {snapshot_id}")
    rows.write.mode("errorifexists").option("ignoreNullFields", "false").json(output)


def hdfs_path(value: str) -> str:
    error = "expected an absolute hdfs://authority/path URI"
    try:
        path = urlsplit(value)
        valid_authority = path.hostname and path.username is None and path.port != 0
    except ValueError:
        raise argparse.ArgumentTypeError(error) from None
    if (
        path.scheme != "hdfs"
        or not valid_authority
        or not path.path.strip("/")
        or path.query
        or path.fragment
    ):
        raise argparse.ArgumentTypeError(error)
    return value


def utc_minute(value: str) -> datetime:
    try:
        instant = datetime.fromisoformat(value.replace("Z", "+00:00"))
        if instant.utcoffset() != timezone.utc.utcoffset(None) or instant.second or instant.microsecond:
            raise ValueError
    except ValueError:
        raise argparse.ArgumentTypeError("expected a UTC minute boundary with Z or +00:00") from None
    return instant


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Ingest Bronze Kafka events or export one Iceberg snapshot.")
    parser.add_argument("--mode", choices=("bank", "security", "silver-security"), default="bank")
    parser.add_argument("--bootstrap-servers")
    parser.add_argument("--topic", help="single Kafka topic")
    parser.add_argument("--checkpoint", type=hdfs_path, help="durable HDFS streaming checkpoint")
    parser.add_argument("--snapshot-id", type=int, help="Iceberg snapshot ID for export or Silver input")
    parser.add_argument("--output", type=hdfs_path, help="new HDFS directory for snapshot JSON Lines")
    parser.add_argument("--start-time", type=utc_minute)
    parser.add_argument("--end-time", type=utc_minute)
    return validate_args(parser, parser.parse_args(argv))


def validate_args(parser: argparse.ArgumentParser, args: argparse.Namespace) -> argparse.Namespace:
    ingest_args = (args.bootstrap_servers, args.topic, args.checkpoint)
    if args.snapshot_id is not None and not 0 < args.snapshot_id < 2**63:
        parser.error("--snapshot-id must be a positive signed 64-bit integer")
    if args.mode == "silver-security":
        if any(value is not None for value in (*ingest_args, args.output)):
            parser.error("Silver accepts only snapshot and time bounds")
        if args.start_time and args.end_time and args.start_time >= args.end_time:
            parser.error("--start-time must precede --end-time")
        return args
    if args.start_time or args.end_time:
        parser.error("time bounds require --mode silver-security")
    if args.snapshot_id is not None:
        if args.mode != "bank" or args.output is None or any(arg is not None for arg in ingest_args):
            parser.error("snapshot export requires --output and accepts no ingestion flags")
    elif not all(ingest_args) or args.output is not None:
        parser.error("ingestion requires --bootstrap-servers, --topic and --checkpoint")
    elif not re.fullmatch(r"(?!\.{1,2}$)[A-Za-z0-9._-]{1,249}", args.topic):
        parser.error("--topic must be a single Kafka topic name")
    elif args.mode == "security":
        if args.topic != "security_events":
            parser.error("security ingestion requires --topic security_events")
        bank = os.environ.get("BRONZE_CHECKPOINT", "hdfs://namenode:8020/saltation/checkpoints/bronze")
        bank_path = posixpath.normpath(urlsplit(bank).path)
        security_path = posixpath.normpath(urlsplit(args.checkpoint).path)
        if posixpath.commonpath([bank_path, security_path]) in (bank_path, security_path):
            parser.error("security ingestion requires a checkpoint separate from the bank checkpoint")
    return args


@contextmanager
def writer_lock(spark: SparkSession) -> Iterator[None]:
    warehouse = spark.conf.get("spark.sql.catalog.lake.warehouse")
    lock_path = hdfs_path(f"{warehouse.rstrip('/')}/.bronze-writer.lock")
    context = spark.sparkContext
    path = context._jvm.org.apache.hadoop.fs.Path(lock_path)
    fs = path.getFileSystem(context._jsc.hadoopConfiguration())
    fs.mkdirs(path.getParent())
    stream = fs.create(path, False)
    try:
        stream.writeBytes(context.applicationId + "\n")
        stream.close()
        yield
    finally:
        stream.close()
        if not fs.delete(path, False):
            raise RuntimeError(f"could not remove Bronze writer lock at {lock_path}")


def publish_security(spark: SparkSession, args: argparse.Namespace) -> None:
    from pyspark.sql import functions as F

    if __package__:
        from .silver_security import features_1m, normalized_frames
    else:
        from silver_security import features_1m, normalized_frames

    spark.conf.set("spark.sql.session.timeZone", "UTC")
    spark.conf.set("spark.sql.ansi.enabled", "true")
    context = spark.sparkContext
    path = context._jvm.org.apache.hadoop.fs.Path
    warehouse = spark.conf.get("spark.sql.catalog.lake.warehouse").rstrip("/")
    directory = path(f"{warehouse}/metadata/security-silver")
    fs = directory.getFileSystem(context._jsc.hadoopConfiguration())
    fs.mkdirs(directory)

    def write_json(name, data):
        temporary = path(directory, f".{uuid4()}.tmp")
        stream = fs.create(temporary, False)
        try:
            stream.writeBytes(json.dumps(data, sort_keys=True) + "\n")
        finally:
            stream.close()
        if not fs.rename(temporary, path(directory, name)):
            raise RuntimeError(f"could not publish {name}")

    def read_json(name):
        stream = fs.open(path(directory, name))
        try:
            return json.loads(stream.readLine())
        finally:
            stream.close()

    publications = sorted(
        entry.getPath().getName()
        for entry in fs.listStatus(directory)
        if re.fullmatch(r"[0-9]{20}\.json", entry.getPath().getName())
    )
    previous = read_json(publications[-1]) if publications else None
    pending_path = path(directory, "pending.json")
    pending = read_json("pending.json") if fs.exists(pending_path) else None
    if pending and previous and previous["publication"] == pending["publication"]:
        if not fs.delete(pending_path, False):
            raise RuntimeError("could not clear completed Silver publication")
        pending = None

    table_loader = context._jvm.org.apache.iceberg.spark.Spark3Util
    bronze_table = table_loader.loadIcebergTable(spark._jsparkSession, SECURITY_TABLE)
    snapshot_id = args.snapshot_id or (pending and pending["bronze_snapshot_id"])
    snapshot = bronze_table.snapshot(snapshot_id) if snapshot_id else bronze_table.currentSnapshot()
    if snapshot is None:
        raise ValueError(f"Bronze snapshot unavailable: {snapshot_id or 'main'}")
    snapshot_id = snapshot.snapshotId()
    sequence = snapshot.sequenceNumber()
    if previous and sequence < previous["bronze_sequence"]:
        raise ValueError("Silver publication would regress the Bronze snapshot")

    bronze = spark.sql(f"SELECT * FROM {SECURITY_TABLE} VERSION AS OF {snapshot_id}")
    invalid = bronze.where(F.col("ingest_ts").isNull()).select("content_id").first()
    if invalid:
        raise ValueError(f"{invalid.content_id}: invalid ingest_ts")
    start_time, end_time = args.start_time, args.end_time
    if pending:
        start_time = start_time or datetime.fromisoformat(pending["start_time"])
        end_time = end_time or datetime.fromisoformat(pending["end_time"])
    selected = F.lit(True)
    if start_time:
        selected = selected & (F.col("ingest_ts") >= F.lit(start_time))
    if end_time:
        selected = selected & (F.col("ingest_ts") < F.lit(end_time))
    if previous and sequence > previous["bronze_sequence"] and (start_time or end_time):
        prior = spark.sql(
            f"SELECT * FROM {SECURITY_TABLE} VERSION AS OF {int(previous['bronze_snapshot_id'])}"
        )
        outside = bronze.where(~selected).select("content_id")
        if outside.join(prior.select("content_id"), "content_id", "left_anti").take(1):
            raise ValueError("bounds omit minutes touched since the last publication")
    bronze = bronze.where(selected)
    bounds = bronze.select(
        F.unix_seconds(F.date_trunc("minute", F.min("ingest_ts"))).alias("start"),
        (F.unix_seconds(F.date_trunc("minute", F.max("ingest_ts"))) + 60).alias("end"),
    ).first()
    if bounds.start is None and (start_time is None or end_time is None):
        if pending:
            raise ValueError(f"retry the pending Silver publication: {pending}")
        print("No observations in the selected Bronze interval", flush=True)
        return
    start = int(start_time.timestamp()) if start_time else bounds.start
    end = int(end_time.timestamp()) if end_time else bounds.end
    publication = previous["publication"] + 1 if previous else 1
    manifest = {
        "publication": publication,
        "bronze_snapshot_id": snapshot_id,
        "bronze_sequence": sequence,
        "start_time": datetime.fromtimestamp(start, timezone.utc).isoformat(),
        "end_time": datetime.fromtimestamp(end, timezone.utc).isoformat(),
    }
    if pending and pending != manifest:
        raise ValueError(f"retry the pending Silver publication: {pending}")

    alerts, connections = normalized_frames(bronze)
    features = features_1m(alerts, connections).persist()
    try:
        features.count()
        if not pending:
            write_json("pending.json", manifest)
        spark.sql("CREATE NAMESPACE IF NOT EXISTS lake.silver")
        outputs = {}
        for name, frame, keys, time_column in (
            ("security_alerts", alerts, ("content_id",), "observed_time"),
            ("security_connections", connections, ("content_id",), "observed_time"),
            ("security_features_1m", features, ("sensor", "source_host", "window_start"), "window_start"),
        ):
            table = f"lake.silver.{name}"
            frame.createOrReplaceTempView("silver_source")
            spark.sql(
                f"CREATE TABLE IF NOT EXISTS {table} USING iceberg AS SELECT * FROM silver_source LIMIT 0"
            )
            matches = " AND ".join(f"t.{key} = s.{key}" for key in keys)
            changed = " AND ".join(f"t.{c} <=> s.{c}" for c in frame.columns if c not in keys)
            spark.sql(f"""
                MERGE INTO {table} t USING silver_source s ON {matches}
                WHEN MATCHED AND NOT ({changed}) THEN UPDATE SET *
                WHEN NOT MATCHED THEN INSERT *
            """).collect()
            target = table_loader.loadIcebergTable(spark._jsparkSession, table)
            if target.currentSnapshot() is None:
                target.newAppend().commit()
                target.refresh()
            outputs[table] = target.currentSnapshot().snapshotId()
            snapshot_rows = spark.sql(f"SELECT * FROM {table} VERSION AS OF {outputs[table]}")
            timestamp = F.col(time_column)
            actual = snapshot_rows.where(
                (timestamp >= F.timestamp_seconds(F.lit(start)))
                & (timestamp < F.timestamp_seconds(F.lit(end)))
            ).select(*frame.columns)
            if frame.exceptAll(actual).take(1) or actual.exceptAll(frame).take(1):
                raise RuntimeError(f"Silver reconciliation failed for {table}")

        manifest["silver_snapshots"] = outputs
        write_json(f"{publication:020d}.json", manifest)
        if not fs.delete(pending_path, False):
            raise RuntimeError("could not clear completed Silver publication")
        print(json.dumps(manifest, sort_keys=True), flush=True)
    finally:
        spark.catalog.dropTempView("silver_source")
        features.unpersist()
        connections.unpersist()
        alerts.unpersist()


def main() -> None:
    args = parse_args()
    from pyspark.sql import SparkSession

    spark = SparkSession.builder.appName("saltation-bronze-yarn").getOrCreate()
    try:
        if args.mode == "silver-security":
            with writer_lock(spark):
                publish_security(spark, args)
        elif args.snapshot_id is None:
            with writer_lock(spark):
                current = ingest(spark, args.bootstrap_servers, args.topic, args.checkpoint, args.mode)
            print(f"BRONZE_SNAPSHOT_ID={json.dumps(current)}", flush=True)
        else:
            read_snapshot(spark, args.snapshot_id, args.output)
    finally:
        spark.stop()


if __name__ == "__main__":
    main()
