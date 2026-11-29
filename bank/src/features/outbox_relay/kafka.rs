use std::time::Duration;

use rdkafka::ClientConfig;
use rdkafka::error::KafkaError;
use rdkafka::producer::{FutureProducer, FutureRecord};

const DEFAULT_TOPIC: &str = "bank_events";

pub struct KafkaConfig {
    pub bootstrap_servers: String,
    pub topic: String,
}

impl KafkaConfig {
    pub fn from_env() -> Option<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let setting = |key| {
            lookup(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Some(Self {
            bootstrap_servers: setting("KAFKA_BOOTSTRAP_SERVERS")?,
            topic: setting("KAFKA_TOPIC").unwrap_or_else(|| DEFAULT_TOPIC.to_owned()),
        })
    }
}

pub struct KafkaSink {
    producer: FutureProducer,
    topic: String,
}

impl KafkaSink {
    pub fn new(config: KafkaConfig) -> Result<Self, KafkaError> {
        let producer = ClientConfig::new()
            .set("bootstrap.servers", config.bootstrap_servers)
            .set("acks", "all")
            .set("enable.idempotence", "true")
            .set("message.timeout.ms", "5000")
            .set("linger.ms", "0")
            .set("allow.auto.create.topics", "false")
            .create()?;
        Ok(Self {
            producer,
            topic: config.topic,
        })
    }

    pub(super) async fn publish_batch(&self, rows: &[(String, String)]) -> Result<(), KafkaError> {
        for (id, json) in rows {
            let record = FutureRecord::to(&self.topic).key(id).payload(json);
            self.producer
                .send(record, Duration::ZERO)
                .await
                .map_err(|(error, _)| error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rdkafka::Message;
    use rdkafka::consumer::{Consumer, StreamConsumer};
    use rdkafka::error::RDKafkaErrorCode;
    use rdkafka::mocking::MockCluster;
    use rdkafka::types::{RDKafkaApiKey, RDKafkaRespErr};
    use rdkafka::{Offset, TopicPartitionList};

    use super::*;

    #[test]
    fn kafka_requires_bootstrap_servers_and_defaults_topic() {
        let config = KafkaConfig::from_lookup(|key| match key {
            "KAFKA_TOPIC" => Some("custom_events".to_owned()),
            _ => None,
        });
        assert!(config.is_none());

        let config = KafkaConfig::from_lookup(|key| match key {
            "KAFKA_BOOTSTRAP_SERVERS" => Some(" broker:9092 ".to_owned()),
            "KAFKA_TOPIC" => Some(" ".to_owned()),
            _ => None,
        })
        .expect("Kafka enabled");
        assert_eq!(config.bootstrap_servers, "broker:9092");
        assert_eq!(config.topic, "bank_events");
    }

    #[tokio::test]
    async fn kafka_producer_reports_broker_failure_and_recovers_in_batch_order() {
        let cluster = MockCluster::new(1).expect("mock Kafka cluster");
        cluster.create_topic(DEFAULT_TOPIC, 1, 1).expect("topic");
        let bootstrap_servers = cluster.bootstrap_servers();
        let sink = KafkaSink::new(KafkaConfig {
            bootstrap_servers: bootstrap_servers.clone(),
            topic: DEFAULT_TOPIC.to_owned(),
        })
        .expect("producer");
        let rows = [
            ("event-001".to_owned(), r#"{ "amount": 10 }"#.to_owned()),
            ("event-002".to_owned(), r#"{"amount":20}"#.to_owned()),
        ];

        cluster.request_errors(
            RDKafkaApiKey::Produce,
            &[
                RDKafkaRespErr::RD_KAFKA_RESP_ERR_NO_ERROR,
                RDKafkaRespErr::RD_KAFKA_RESP_ERR_INVALID_RECORD,
            ],
        );
        let error = sink
            .publish_batch(&rows)
            .await
            .expect_err("broker rejection");
        assert_eq!(
            error.rdkafka_error_code(),
            Some(RDKafkaErrorCode::InvalidRecord)
        );
        sink.publish_batch(&rows).await.expect("acknowledged retry");

        let consumer: StreamConsumer = ClientConfig::new()
            .set("bootstrap.servers", bootstrap_servers)
            .set("group.id", "outbox-producer-test")
            .create()
            .expect("consumer");
        let mut assignment = TopicPartitionList::new();
        assignment
            .add_partition_offset(DEFAULT_TOPIC, 0, Offset::Beginning)
            .expect("starting offset");
        consumer.assign(&assignment).expect("assign partition");
        for (offset, (id, json)) in std::iter::once(&rows[0]).chain(&rows).enumerate() {
            let message = tokio::time::timeout(Duration::from_secs(5), consumer.recv())
                .await
                .expect("consume deadline")
                .expect("record");
            assert_eq!(message.offset(), offset as i64);
            assert_eq!(message.key(), Some(id.as_bytes()));
            assert_eq!(message.payload(), Some(json.as_bytes()));
        }
    }
}
