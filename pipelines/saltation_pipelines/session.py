import os
from collections.abc import Iterator
from contextlib import contextmanager
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pyspark.sql import SparkSession


@contextmanager
def spark_session(job: str) -> Iterator[SparkSession]:
    from pyspark import SparkConf, SparkContext
    from pyspark.sql import SparkSession

    launch = SparkConf().setMaster("yarn")
    if not any(
        key in os.environ for key in ("PYSPARK_GATEWAY_PORT", "PYSPARK_SUBMIT_ARGS", "SPARK_CONF_DIR")
    ):
        launch.set(
            "spark.jars.packages",
            "org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:1.12.0,"
            "org.apache.spark:spark-sql-kafka-0-10_2.13:4.1.3",
        )
    SparkContext._ensure_initialized(conf=launch)
    defaults = {
        "spark.sql.extensions": "org.apache.iceberg.spark.extensions.IcebergSparkSessionExtensions",
        "spark.sql.catalog.lake": "org.apache.iceberg.spark.SparkCatalog",
        "spark.sql.catalog.lake.type": "hadoop",
        "spark.sql.catalog.lake.cache-enabled": "false",
        "spark.sql.catalog.lake.warehouse": os.environ.get(
            "ICEBERG_WAREHOUSE", "hdfs://namenode:8020/saltation/warehouse"
        ),
    }
    conf = SparkConf()
    for key, value in defaults.items():
        conf.setIfMissing(key, value)
    spark = SparkSession.builder.config(conf=conf).appName(f"saltation-{job}").getOrCreate()
    try:
        spark.conf.set("spark.sql.session.timeZone", "UTC")
        if job in ("bank-bronze", "security-bronze", "security-silver"):
            from pyspark import cloudpickle

            from . import bronze_yarn, silver_security

            cloudpickle.register_pickle_by_value(bronze_yarn)
            cloudpickle.register_pickle_by_value(silver_security)
        yield spark
    finally:
        spark.stop()
