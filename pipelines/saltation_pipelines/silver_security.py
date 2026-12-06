"""Silver transforms for a bounded slice of security Bronze events."""

import json
import re
import sys
from datetime import datetime, timedelta
from decimal import Decimal

from pyspark.sql import functions as F

_EPOCH = datetime(1970, 1, 1)
_COMMON = "raw_timestamp string, event_us long, proto string, service string"
_ALERT = "src_addr string, src_port int, dst_addr string, dst_port int, gid long, sid long, rev long"
_CONN = "orig_h string, orig_p int, resp_h string, resp_p int, uid string, conn_state string, history string"


def _decode(content_id, sensor, observed_us, raw_body, stream):
    def invalid(field):
        raise ValueError(f"content_id={content_id!r} invalid {field}")

    if not content_id:
        invalid("content_id")
    if not sensor or not sensor.strip():
        invalid("sensor")
    if observed_us is None:
        invalid("ingest_ts")
    try:
        body = json.loads(raw_body, parse_float=Decimal)
    except (ValueError, TypeError):
        invalid("raw_body")
    if not isinstance(body, dict):
        invalid("raw_body")

    def string(key, optional=False):
        value = body.get(key)
        if optional and value is None:
            return None
        if not isinstance(value, str) or not value.strip():
            invalid(key)
        return value

    def integer(key, maximum=2**63 - 1, optional=False):
        value = body.get(key)
        if optional and value is None:
            return None
        if type(value) is not int or not 0 <= value <= maximum:
            invalid(key)
        return value

    common = (string("proto"), string("service", optional=True))
    if stream == "alert":
        raw = string("timestamp")
        if not re.fullmatch(r"[0-9]{2}/[0-9]{2}-[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}", raw):
            invalid("timestamp")
        observed = _EPOCH + timedelta(microseconds=observed_us)
        matches = []
        for year in (observed.year - 1, observed.year):
            try:
                event = datetime.strptime(f"{year}/{raw}", "%Y/%m/%d-%H:%M:%S.%f")
            except ValueError:
                continue
            if timedelta(0) <= observed - event <= timedelta(days=1):
                matches.append(event)
        if len(matches) != 1:
            invalid("timestamp")
        delta = matches[0] - _EPOCH
        micros = delta // timedelta(microseconds=1)
        return (
            raw,
            micros,
            *common,
            string("src_addr"),
            integer("src_port", 65535),
            string("dst_addr"),
            integer("dst_port", 65535),
            integer("gid", optional=True),
            integer("sid", optional=True),
            integer("rev", optional=True),
            string("action", optional=True),
            string("msg", optional=True),
        )

    ts = body.get("ts")
    if type(ts) not in (int, Decimal) or not Decimal("-62135596800") <= ts < Decimal("253402300800"):
        invalid("ts")
    duration = body.get("duration")
    if type(duration) not in (int, Decimal) or not 0 <= duration <= sys.float_info.max:
        invalid("duration")
    uid_val = body.get("uid")
    if isinstance(uid_val, str) and uid_val.strip():
        uid_str = uid_val
    elif type(uid_val) is int and 0 <= uid_val <= 2**63 - 1:
        uid_str = str(uid_val)
    else:
        invalid("uid")
    return (
        str(ts),
        int(ts * 1000000),
        *common,
        string("id.orig_h"),
        integer("id.orig_p", 65535),
        string("id.resp_h"),
        integer("id.resp_p", 65535),
        uid_str,
        string("conn_state"),
        string("history", optional=True),
        float(duration),
        integer("orig_bytes"),
        integer("resp_bytes"),
    )


def normalized_frames(bronze):
    """Return materialized (alerts, connections). Caller owns both caches."""
    kind = F.col("log_type")
    unknown = bronze.where(kind.isNull() | ~kind.isin("alert", "conn")).select("content_id").take(1)
    if unknown:
        raise ValueError(f"content_id={unknown[0][0]!r} invalid log_type")

    frames = []
    try:
        for stream, fields in (
            ("alert", _ALERT + ", action string, msg string"),
            ("conn", _CONN + ", duration double, orig_bytes long, resp_bytes long"),
        ):
            decode = F.udf(_decode, _COMMON + ", " + fields)
            frame = (
                bronze.where(F.col("log_type") == stream)
                .select(
                    "content_id",
                    "sensor",
                    F.col("ingest_ts").alias("observed_time"),
                    decode("content_id", "sensor", F.unix_micros("ingest_ts"), "raw_body", "log_type").alias(
                        "data"
                    ),
                )
                .select("*", "data.*")
                .drop("data")
                .withColumn("event_time", F.timestamp_micros("event_us"))
                .drop("event_us")
            )
            frames.append(frame.cache())
            frame.count()
    except Exception:
        for frame in frames:
            frame.unpersist()
        raise
    return tuple(frames)


def features_1m(alerts, connections):
    """Aggregate completed flows and alerts by UTC observation minute."""
    alert_events = alerts.select(
        "sensor", F.col("src_addr").alias("source_host"), "observed_time", "sid", F.lit(1).alias("alert")
    )
    flows = connections.select(
        "sensor",
        F.col("orig_h").alias("source_host"),
        "observed_time",
        "resp_h",
        "resp_p",
        "orig_bytes",
        "resp_bytes",
        "duration",
        "conn_state",
        F.lit(1).alias("flow"),
    )
    events = alert_events.unionByName(flows, allowMissingColumns=True)
    failed = F.when(F.col("conn_state").isin("S0", "REJ", "RSTO"), 1.0).otherwise(0.0)
    grouped = events.groupBy("sensor", "source_host", F.window("observed_time", "1 minute")).agg(
        F.max("observed_time").alias("max_observed_time"),
        F.count("alert").alias("alert_count_1m"),
        F.count("flow").alias("connection_count_1m"),
        F.countDistinct("sid").alias("distinct_sid_count"),
        F.countDistinct("resp_h").alias("distinct_dst_ips"),
        F.countDistinct("resp_p").alias("distinct_dst_ports"),
        F.coalesce(F.sum("orig_bytes"), F.lit(0)).alias("total_orig_bytes"),
        F.coalesce(F.sum("resp_bytes"), F.lit(0)).alias("total_resp_bytes"),
        F.avg("duration").alias("mean_duration"),
        F.max("duration").alias("max_duration"),
        F.coalesce(F.avg(F.when(F.col("flow").isNotNull(), failed)), F.lit(0.0)).alias("failed_conn_ratio"),
    )
    return grouped.select(
        "sensor",
        "source_host",
        F.col("window.start").alias("window_start"),
        F.col("window.end").alias("window_end"),
        "max_observed_time",
        "alert_count_1m",
        "connection_count_1m",
        "distinct_sid_count",
        "distinct_dst_ips",
        "distinct_dst_ports",
        "total_orig_bytes",
        "total_resp_bytes",
        "mean_duration",
        "max_duration",
        "failed_conn_ratio",
        F.greatest("window.end", "max_observed_time").alias("feature_ready_time"),
    )
