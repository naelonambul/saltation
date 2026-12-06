#!/usr/bin/env bash
set -euo pipefail

if [[ $# == 0 ]]; then
    set -- --bootstrap-servers "$KAFKA_BOOTSTRAP_SERVERS" --topic "$KAFKA_TOPIC" --checkpoint "$BRONZE_CHECKPOINT"
fi

exec /opt/spark/bin/spark-submit \
    --master yarn --deploy-mode cluster --conf spark.yarn.maxAppAttempts=1 \
    --driver-memory 768m --executor-memory 768m --executor-cores 1 --num-executors 1 \
    --conf spark.driver.memoryOverhead=512 --conf spark.executor.memoryOverhead=512 \
    --conf spark.sql.shuffle.partitions=4 \
    --conf spark.jars.ivy=/var/lib/spark/ivy \
    --conf spark.jars.ivySettings=/opt/saltation/ivy.xml \
    --conf spark.sql.extensions=org.apache.iceberg.spark.extensions.IcebergSparkSessionExtensions \
    --conf spark.sql.catalog.lake=org.apache.iceberg.spark.SparkCatalog \
    --conf spark.sql.catalog.lake.type=hadoop \
    --conf spark.sql.catalog.lake.cache-enabled=false \
    --conf "spark.sql.catalog.lake.warehouse=$ICEBERG_WAREHOUSE" \
    --py-files /opt/saltation/silver_security.py \
    --packages org.apache.iceberg:iceberg-spark-runtime-4.1_2.13:1.12.0,org.apache.spark:spark-sql-kafka-0-10_2.13:4.1.3 \
    /opt/saltation/bronze_yarn.py "$@"
