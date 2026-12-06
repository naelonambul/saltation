import json
from uuid import uuid4

BANK_BRONZE = "lake.bronze.raw_bank_events"
BANK_SILVER = "lake.silver.bank_events"
BANK_GOLD = "lake.gold_dw.daily_channel_counts"
BANK_FEATURES = "lake.ai_ready.bank_features"


def _snapshot(spark, table, snapshot_id):
    if type(snapshot_id) is not int or not 0 < snapshot_id < 2**63:
        raise ValueError("snapshot_id must be a positive signed 64-bit integer")
    return spark.read.option("snapshot-id", str(snapshot_id)).table(table)


def _bank_frames(bronze):
    from pyspark.sql import Window
    from pyspark.sql import functions as F

    order = Window.partitionBy("event_id").orderBy(
        "recorded_at", "occurred_at", "channel", "event_type", "request_id", "payload"
    )
    silver = (
        bronze.withColumn("rank", F.row_number().over(order))
        .filter(F.col("rank") == 1)
        .withColumn("event_time", F.to_timestamp("occurred_at"))
        .withColumn("business_date", F.to_date(F.from_utc_timestamp("event_time", "Asia/Seoul")))
        .select(
            "event_id",
            "event_time",
            "business_date",
            "channel",
            "event_type",
            "request_id",
            F.length("payload").alias("payload_len"),
        )
    )
    gold = silver.groupBy("business_date", "channel").agg(
        F.count("*").alias("event_count"), F.countDistinct("request_id").alias("distinct_requests")
    )
    label = (F.col("event_type") == "transfer") | (
        (F.col("event_type") == "request.completed") & (F.col("payload_len") > 20)
    )
    features = silver.select(
        F.crc32("channel").alias("channel_code"),
        F.crc32("event_type").alias("event_type_code"),
        "payload_len",
        F.when(F.hour(F.from_utc_timestamp("event_time", "Asia/Seoul")) < 6, 1)
        .otherwise(0)
        .alias("is_night_kst"),
        F.when(label, 1).otherwise(0).alias("label"),
    )
    return silver, gold, features


def _head(spark, table):
    return spark.sql(f"SELECT snapshot_id FROM {table}.refs WHERE name = 'main'").first()


def bank_transform(spark, snapshot_id):
    from pyspark.sql import functions as F

    spark.conf.set("spark.sql.session.timeZone", "UTC")
    bronze = _snapshot(spark, BANK_BRONZE, snapshot_id)
    summary = {"status": "ok", "bronze_snapshot_id": snapshot_id, "bronze_rows": bronze.count()}
    if not summary["bronze_rows"]:
        raise ValueError("bank snapshot contains no events")
    tables = (BANK_SILVER, BANK_GOLD, BANK_FEATURES)
    for table, frame, key in zip(tables, _bank_frames(bronze), ("silver", "gold", "ai_ready"), strict=True):
        expected = frame.count()
        spark.sql(f"CREATE NAMESPACE IF NOT EXISTS {table.rsplit('.', 1)[0]}")
        spark.sql(f"CREATE TABLE IF NOT EXISTS {table} ({frame.schema.toDDL()}) USING iceberg")
        before = _head(spark, table)
        frame.writeTo(table).overwrite(F.lit(True))
        after = _head(spark, table)
        if after is None or after == before:
            raise RuntimeError(f"No new snapshot for {table}")
        current = after.snapshot_id
        commit = spark.table(f"{table}.snapshots").filter(F.col("snapshot_id") == current).first()
        if commit is None or commit.parent_id != (before.snapshot_id if before else None):
            raise RuntimeError(f"Concurrent write detected on {table}")
        actual = _snapshot(spark, table, current).count()
        if actual != expected:
            raise RuntimeError(f"{table} snapshot {current} has {actual} rows, expected {expected}")
        summary[f"{key}_snapshot_id"] = current
        summary[f"{key}_rows"] = actual
    return summary


def export_features(spark, snapshot_id, output):
    source = _snapshot(spark, BANK_FEATURES, snapshot_id)
    context = spark.sparkContext
    jvm = context._jvm
    conf = context._jsc.hadoopConfiguration()
    hadoop = jvm.org.apache.hadoop.fs
    target = hadoop.Path(str(output))
    fs = target.getFileSystem(conf)
    target = fs.makeQualified(target)
    if fs.exists(target):
        raise FileExistsError(str(target))
    stage = hadoop.Path(target.getParent(), f".{target.getName()}.{uuid4().hex}")
    try:
        source.write.mode("errorifexists").parquet(stage.toString())
        parts = sorted(
            entry.getPath().getName()
            for entry in fs.listStatus(stage)
            if entry.isFile() and entry.getPath().getName().endswith(".parquet")
        )
        exported = spark.read.parquet(*(hadoop.Path(stage, name).toString() for name in parts))
        count = exported.count()
        if exported.dtypes != source.dtypes or count != source.count():
            raise RuntimeError("exported feature schema or row count differs from snapshot")
        manifest = {
            "source_table": BANK_FEATURES,
            "snapshot_id": snapshot_id,
            "row_count": count,
            "schema": [{"name": f.name, "type": f.dataType.simpleString()} for f in source.schema],
            "parts": [],
        }
        for name in parts:
            stream = fs.open(hadoop.Path(stage, name))
            try:
                digest = jvm.org.apache.commons.codec.digest.DigestUtils.sha256Hex(stream)
            finally:
                stream.close()
            manifest["parts"].append({"name": name, "sha256": digest})
        stream = fs.create(hadoop.Path(stage, "manifest.json"), False)
        try:
            stream.write(bytearray(json.dumps(manifest).encode()))
        finally:
            stream.close()
        options = context._gateway.new_array(hadoop.Options.Rename, 0)
        hadoop.FileContext.getFileContext(target.toUri(), conf).rename(stage, target, options)
        return manifest
    finally:
        fs.delete(stage, True)
