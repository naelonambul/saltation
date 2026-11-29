FROM apache/spark:4.1.3-scala2.13-java17-python3-ubuntu@sha256:9b0a6c2c860f5e7d18dd5270286fef32a09c7f5a7e2b0dbe5642de8a3a02ab3e
USER root
RUN curl -fsSL --retry 3 https://dlcdn.apache.org/hadoop/common/hadoop-3.5.0/hadoop-3.5.0-aarch64.tar.gz -o /tmp/hadoop.tar.gz \
 && echo 'feaa20fea4709050ee993aae23b05720383a0d65aeda97c68d042e52564e8e77a83196a5a6973abdc690a1e600a73308ade56ccf9baeec231d1cf0810703430f  /tmp/hadoop.tar.gz' | sha512sum -c - \
 && mkdir -p /opt/hadoop /data/name /data/data /opt/saltation /var/lib/spark \
 && tar -xzf /tmp/hadoop.tar.gz -C /opt/hadoop --strip-components=1 \
 && rm /tmp/hadoop.tar.gz \
 && chown -R spark /data /var/lib/spark
COPY core-site.xml hdfs-site.xml yarn-site.xml /opt/hadoop/etc/hadoop/
COPY ivy.xml /opt/saltation/
ENV HADOOP_HOME=/opt/hadoop HADOOP_CONF_DIR=/opt/hadoop/etc/hadoop YARN_CONF_DIR=/opt/hadoop/etc/hadoop \
    HADOOP_LOG_DIR=/tmp/hadoop-logs YARN_LOG_DIR=/tmp/hadoop-logs HADOOP_HEAPSIZE_MAX=512m
USER spark
ENTRYPOINT []
