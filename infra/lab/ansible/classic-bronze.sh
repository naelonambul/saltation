#!/usr/bin/env bash
set -euo pipefail

if [[ "$(id -un)" != saltation-classic ]]; then
    printf '%s\n' 'Run saltation-bronze as saltation-classic.' >&2
    exit 2
fi

: "${SPARK_HOME:?Set SPARK_HOME to the native Spark installation}"
: "${SPARK_CONF_DIR:?Set SPARK_CONF_DIR to the native Spark configuration}"
: "${HADOOP_CONF_DIR:?Set HADOOP_CONF_DIR to the native Hadoop configuration}"
: "${ICEBERG_WAREHOUSE:?Set ICEBERG_WAREHOUSE to the HDFS warehouse}"
export SPARK_CONF_DIR HADOOP_CONF_DIR
export YARN_CONF_DIR="$HADOOP_CONF_DIR"

if (( $# == 0 )); then
    : "${KAFKA_BOOTSTRAP_SERVERS:?Set KAFKA_BOOTSTRAP_SERVERS}"
    : "${BRONZE_CHECKPOINT:?Set BRONZE_CHECKPOINT to the durable HDFS path}"
    set -- --bootstrap-servers "$KAFKA_BOOTSTRAP_SERVERS" --topic bank_events --checkpoint "$BRONZE_CHECKPOINT"
fi

app=/opt/saltation-bronze
cache="${XDG_CACHE_HOME:-$HOME/.cache}/saltation-spark/ivy"
mkdir -p "$cache"
exec "$SPARK_HOME/bin/spark-submit" \
    --master yarn --deploy-mode cluster --conf spark.yarn.maxAppAttempts=1 \
    --driver-memory 768m --executor-memory 768m --executor-cores 1 --num-executors 1 \
    --conf spark.driver.memoryOverhead=512 --conf spark.executor.memoryOverhead=512 \
    --conf spark.sql.shuffle.partitions=4 \
    --conf "spark.jars.ivy=$cache" --conf "spark.jars.ivySettings=$app/ivy.xml" \
    --conf spark.sql.extensions=org.apache.iceberg.spark.extensions.IcebergSparkSessionExtensions \
    --conf spark.sql.catalog.lake=org.apache.iceberg.spark.SparkCatalog \
    --conf spark.sql.catalog.lake.type=hadoop --conf spark.sql.catalog.lake.cache-enabled=false \
    --conf "spark.sql.catalog.lake.warehouse=$ICEBERG_WAREHOUSE" \
    --packages org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:1.12.0,org.apache.spark:spark-sql-kafka-0-10_2.13:4.1.3 \
    "$app/bronze_yarn.py" "$@"
