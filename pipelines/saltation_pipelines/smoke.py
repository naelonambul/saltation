from typing import TYPE_CHECKING

from .config import PipelineConfig
from .session import get_table_snapshot_id, get_table_snapshot_state

if TYPE_CHECKING:
    from pyspark.sql.connect.session import SparkSession

BRONZE = "saltation.bronze.raw_bank_events"
SILVER = "saltation.silver.smoke_events"
GOLD = "saltation.gold_dw.smoke_daily"
FEATURES_NAMESPACE = "ai_ready"
FEATURES_TABLE = "smoke_features"
FEATURES = f"saltation.{FEATURES_NAMESPACE}.{FEATURES_TABLE}"


def silver_query(source: str) -> str:
    return f"""
        SELECT event_id, event_time, CAST(event_time + INTERVAL 9 HOURS AS DATE) AS business_date,
               channel, event_type, request_id, LENGTH(payload) AS payload_len
        FROM (
            SELECT event_id, CAST(occurred_at AS TIMESTAMP) AS event_time,
                   channel, event_type, request_id, payload,
                   ROW_NUMBER() OVER (
                       PARTITION BY event_id
                       ORDER BY recorded_at, occurred_at, channel, event_type, request_id, payload
                   ) AS event_rank
            FROM {source}
        ) ranked
        WHERE event_rank = 1
    """


def gold_query(source: str) -> str:
    return f"""
        SELECT business_date, channel, COUNT(*) AS event_count,
               COUNT(DISTINCT request_id) AS distinct_requests
        FROM {source}
        GROUP BY business_date, channel
    """


def features_query(source: str) -> str:
    return f"""
        SELECT CRC32(channel) AS channel_code, CRC32(event_type) AS event_type_code, payload_len,
               CASE WHEN HOUR(event_time + INTERVAL 9 HOURS) < 6 THEN 1 ELSE 0 END AS is_night_kst,
               CASE WHEN event_type = 'transfer'
                         OR (event_type = 'request.completed' AND payload_len > 20)
                    THEN 1 ELSE 0 END AS label
        FROM {source}
    """


def run_smoke(spark: SparkSession, config: PipelineConfig) -> dict[str, int | str]:
    bronze_snapshot_id = get_table_snapshot_id(
        config.lakekeeper_url, config.warehouse, "bronze", "raw_bank_events"
    )
    bronze_source = f"{BRONZE} VERSION AS OF {bronze_snapshot_id}"
    bronze_rows = spark.sql(f"SELECT COUNT(*) FROM {bronze_source}").first()[0]
    if bronze_rows == 0:
        raise ValueError(f"{BRONZE} must contain events for smoke verification")

    spark.sql(f"""
        CREATE TABLE IF NOT EXISTS {SILVER} (
            event_id STRING, event_time TIMESTAMP, business_date DATE, channel STRING,
            event_type STRING, request_id STRING, payload_len INT
        ) USING iceberg
    """).collect()
    spark.sql(f"""
        MERGE INTO {SILVER} existing
        USING ({silver_query(bronze_source)}) batch
        ON batch.event_id = existing.event_id
        WHEN NOT MATCHED THEN INSERT (event_id, event_time, business_date, channel, event_type,
                                      request_id, payload_len)
        VALUES (batch.event_id, batch.event_time, batch.business_date, batch.channel, batch.event_type,
                batch.request_id, batch.payload_len)
    """).collect()

    spark.sql(f"""
        CREATE TABLE IF NOT EXISTS {GOLD} (
            business_date DATE, channel STRING, event_count BIGINT, distinct_requests BIGINT
        ) USING iceberg
    """).collect()
    spark.sql(f"INSERT OVERWRITE {GOLD} {gold_query(SILVER)}").collect()

    feature_table = (config.lakekeeper_url, config.warehouse, FEATURES_NAMESPACE, FEATURES_TABLE)
    before_snapshot_id, _ = get_table_snapshot_state(*feature_table)
    spark.sql(f"""
        CREATE TABLE IF NOT EXISTS {FEATURES} (
            channel_code BIGINT, event_type_code BIGINT, payload_len INT, is_night_kst INT, label INT
        ) USING iceberg
    """).collect()
    spark.sql(f"INSERT OVERWRITE {FEATURES} {features_query(SILVER)}").collect()
    ai_ready_snapshot_id, parent_snapshot_id = get_table_snapshot_state(*feature_table)
    if (
        ai_ready_snapshot_id is None
        or ai_ready_snapshot_id == before_snapshot_id
        or parent_snapshot_id != before_snapshot_id
    ):
        raise RuntimeError("Concurrent write detected on ai_ready.smoke_features")
    ai_ready_rows = spark.sql(
        f"SELECT COUNT(*) FROM {FEATURES} VERSION AS OF {ai_ready_snapshot_id}"
    ).first()[0]

    return {
        "status": "ok",
        "bronze_rows": bronze_rows,
        "silver_rows": spark.table(SILVER).count(),
        "gold_rows": spark.table(GOLD).count(),
        "ai_ready_rows": ai_ready_rows,
        "ai_ready_snapshot_id": ai_ready_snapshot_id,
    }
