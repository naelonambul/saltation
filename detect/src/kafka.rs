use crate::{
    api::{Gate, Ingestion, Store},
    evidence::Event,
    otlp,
};
use rdkafka::{
    ClientConfig, ClientContext, Message,
    consumer::{BaseConsumer, Consumer, ConsumerContext, Rebalance, StreamConsumer},
    error::KafkaError,
};
use std::{
    collections::BTreeMap,
    env,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
struct Group {
    revoked: AtomicBool,
}

impl ClientContext for Group {}
impl ConsumerContext for Group {
    fn pre_rebalance(&self, _: &BaseConsumer<Self>, change: &Rebalance<'_>) {
        if !matches!(change, Rebalance::Assign(_)) {
            self.revoked.store(true, Ordering::Release);
        }
    }
}

pub struct Config {
    brokers: String,
    topic: String,
    group: String,
    offset: String,
    interval: Duration,
    gate: Gate,
}

impl Config {
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::read(|key| env::var(key).ok())
    }

    fn read(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let setting = |key, default: &str| {
            get(key)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default.into())
        };
        let brokers = setting("DETECT_KAFKA_BROKERS", "");
        if brokers.is_empty() {
            return Ok(None);
        }
        let offset = setting("DETECT_KAFKA_START_OFFSET", "latest");
        if !matches!(offset.as_str(), "latest" | "earliest") {
            return Err("invalid DETECT_KAFKA_START_OFFSET".into());
        }
        let seconds = setting("DETECT_KAFKA_FLUSH_INTERVAL_SECS", "15")
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or("invalid DETECT_KAFKA_FLUSH_INTERVAL_SECS")?;
        let min_alerts = setting("DETECT_KAFKA_MIN_ALERTS", "1")
            .parse()
            .map_err(|_| "invalid DETECT_KAFKA_MIN_ALERTS")?;
        let min_probability = match setting("DETECT_KAFKA_MIN_ATTACK_PROB", "").as_str() {
            "" => None,
            value => Some(
                value
                    .parse::<f32>()
                    .ok()
                    .filter(|p| (0.0..=1.0).contains(p))
                    .ok_or("invalid DETECT_KAFKA_MIN_ATTACK_PROB")?,
            ),
        };
        Ok(Some(Self {
            brokers,
            topic: setting("DETECT_KAFKA_TOPIC", "security_events"),
            group: setting("DETECT_KAFKA_GROUP_ID", "saltation-detect"),
            offset,
            interval: Duration::from_secs(seconds.into()),
            gate: Gate {
                min_alerts,
                min_probability,
            },
        }))
    }

    pub fn start(self, store: Store, ingestion: Arc<Ingestion>) -> Result<(), KafkaError> {
        let consumer: StreamConsumer<Group> = ClientConfig::new()
            .set("bootstrap.servers", &self.brokers)
            .set("group.id", &self.group)
            .set("auto.offset.reset", &self.offset)
            .set("enable.auto.offset.store", "false")
            .set("queued.max.messages.kbytes", "8192")
            .set("partition.assignment.strategy", "range")
            .create_with_context(Group::default())?;
        consumer.subscribe(&[&self.topic])?;
        tokio::spawn(async move {
            let mut pending = Pending::default();
            let mut timer = tokio::time::interval(self.interval);
            loop {
                let message = tokio::select! {
                    _ = timer.tick() => None,
                    result = consumer.recv(), if pending.count < 32_768 => Some(result),
                };
                // Eager assignment revokes the whole group of partitions. Replay from committed offsets.
                if consumer.context().revoked.swap(false, Ordering::AcqRel) {
                    pending = Pending::default();
                }
                match message {
                    Some(Err(e)) => eprintln!("Kafka receive failed: {e}"),
                    Some(Ok(message)) => {
                        pending.push(
                            now_us(),
                            message.payload().unwrap_or_default(),
                            message.partition(),
                            message.offset(),
                        );
                    }
                    None => {
                        let now = now_us() / 1000;
                        while let Some(minute) = pending.completed(now) {
                            minute.flush(&ingestion, &store, self.gate, now).await;
                            for (partition, offset) in minute.offsets {
                                if let Err(e) =
                                    consumer.store_offset(&self.topic, partition, offset)
                                {
                                    eprintln!("Kafka offset store failed: {e}");
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }
}

fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64
}

#[derive(Default)]
struct Pending {
    minutes: BTreeMap<i64, Minute>,
    count: usize,
}

impl Pending {
    fn push(&mut self, us: i64, payload: &[u8], partition: i32, offset: i64) {
        let end = (us / 60_000_000 + 1) * 60_000;
        let minute = self.minutes.entry(end).or_default();
        let events = otlp::parse_unique(payload, us, &mut minute.seen);
        self.count += events.len();
        minute.push(events);
        minute.offsets.insert(partition, offset);
    }

    fn completed(&mut self, now: i64) -> Option<Minute> {
        if *self.minutes.first_key_value()?.0 > now {
            return None;
        }
        let (_, minute) = self.minutes.pop_first()?;
        self.count -= minute.count;
        Some(minute)
    }
}

#[derive(Default)]
struct Minute {
    seen: std::collections::HashSet<[u8; 32]>,
    windows: BTreeMap<(String, String), Vec<Event>>,
    offsets: BTreeMap<i32, i64>,
    count: usize,
}

impl Minute {
    fn push(&mut self, events: Vec<Event>) {
        self.count += events.len();
        for event in events {
            self.windows
                .entry((event.sensor.clone(), event.source_host.clone()))
                .or_default()
                .push(event);
        }
    }

    async fn flush(&self, ingestion: &Arc<Ingestion>, store: &Store, gate: Gate, now: i64) {
        for events in self.windows.values() {
            if let Err(e) = ingestion.submit(store, events, now, Some(gate)).await {
                eprintln!("Kafka: skipping invalid window ({e})");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        decisions::{DecisionScorer, Policy},
        evidence::Detector,
        store::InMemoryAlertStore,
    };
    use serde_json::json;

    fn config(settings: &[(&str, &str)]) -> Result<Option<Config>, String> {
        Config::read(|key| {
            settings
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn disabled_ignores_kafka_options_and_defaults_require_alerts() {
        assert!(config(&[]).unwrap().is_none());
        assert!(
            config(&[
                ("DETECT_KAFKA_BROKERS", "  "),
                ("DETECT_KAFKA_START_OFFSET", "bad")
            ])
            .unwrap()
            .is_none()
        );
        let c = config(&[("DETECT_KAFKA_BROKERS", "a:9092,b:9092")])
            .unwrap()
            .unwrap();
        assert_eq!(c.brokers, "a:9092,b:9092");
        assert_eq!(c.topic, "security_events");
        assert_eq!(c.group, "saltation-detect");
        assert_eq!(c.offset, "latest");
        assert_eq!(c.interval, Duration::from_secs(15));
        assert!(!c.gate.allows(0, 1.0));
        assert!(c.gate.allows(1, 0.0));
        assert!(Gate::default().allows(0, 0.0));
    }

    #[test]
    fn overrides_and_invalid_values() {
        let brokers = ("DETECT_KAFKA_BROKERS", "kafka:9092");
        let c = config(&[
            brokers,
            ("DETECT_KAFKA_TOPIC", "other"),
            ("DETECT_KAFKA_GROUP_ID", "group"),
            ("DETECT_KAFKA_START_OFFSET", "earliest"),
            ("DETECT_KAFKA_MIN_ALERTS", "2"),
            ("DETECT_KAFKA_MIN_ATTACK_PROB", "0.5"),
            ("DETECT_KAFKA_FLUSH_INTERVAL_SECS", "3"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(c.topic, "other");
        assert_eq!(c.group, "group");
        assert_eq!(c.offset, "earliest");
        assert_eq!(c.interval, Duration::from_secs(3));
        assert!(!c.gate.allows(1, 0.49));
        assert!(c.gate.allows(0, 0.5));
        assert!(c.gate.allows(2, 0.0));
        for bad in [
            ("DETECT_KAFKA_START_OFFSET", "first"),
            ("DETECT_KAFKA_FLUSH_INTERVAL_SECS", "0"),
            ("DETECT_KAFKA_MIN_ALERTS", "-1"),
            ("DETECT_KAFKA_MIN_ATTACK_PROB", "NaN"),
            ("DETECT_KAFKA_MIN_ATTACK_PROB", "1.1"),
        ] {
            assert!(config(&[brokers, bad]).is_err());
        }
    }

    fn payload(host: &str, alert: bool) -> Vec<u8> {
        let (stream, body) = if alert {
            (
                "alert",
                json!({"src_addr":host,"src_port":1,"dst_addr":"dst","dst_port":80,
                "proto":"TCP","timestamp":"01/01-00:00:00.000000","sid":7}),
            )
        } else {
            (
                "conn",
                json!({"id.orig_h":host,"id.orig_p":1,"id.resp_h":"dst","id.resp_p":80,
                "ts":1,"uid":"abc","conn_state":"SF","proto":"tcp","duration":1,"orig_bytes":10,"resp_bytes":20}),
            )
        };
        serde_json::to_vec(&json!({"resourceLogs":[{"scopeLogs":[{"logRecords":[{
            "attributes":[{"key":"job","value":{"stringValue":"snort"}},
                {"key":"sensor","value":{"stringValue":"edge"}},
                {"key":"log_type","value":{"stringValue":stream}}],
            "body":{"stringValue":body.to_string()}
        }]}]}]}))
        .unwrap()
    }

    #[tokio::test]
    async fn flush_only_closed_minutes_and_schedule_matching_windows() {
        let detector =
            Detector::load("../bank/crates/saltation-ids/tests/fixtures/minimal").unwrap();
        let ingestion = Ingestion::new(Some(detector), DecisionScorer::Mock, Policy::default(), 0);
        let store: Store = Arc::new(InMemoryAlertStore::default());
        let gate = Gate {
            min_alerts: 1,
            min_probability: None,
        };
        let mut pending = Pending::default();
        pending.push(1, &payload("a", false), 0, 7);
        pending.push(2, &payload("a", false), 0, 8);
        pending.push(3, &payload("b", false), 0, 9);
        pending.push(59_999_999, &payload("a", true), 1, 0);
        pending.push(60_000_000, &payload("a", false), 0, 10);
        assert!(pending.completed(59_999).is_none());
        let minute = pending.completed(60_000).unwrap();
        assert_eq!(minute.offsets, BTreeMap::from([(0, 9), (1, 0)]));
        assert_eq!(pending.count, 1);
        minute.flush(&ingestion, &store, gate, 60_000).await;
        tokio::task::yield_now().await;
        let alerts = store.alerts(10);
        assert_eq!(alerts.len(), 1);
        let alert = &alerts[0];
        assert_eq!(alert.evidence.source_host, "a");
        assert_eq!(alert.evidence.features[0], 1.0);
        assert_eq!(alert.evidence.features[8], 1.0);
        assert!(alert.decision().is_some());
        assert!(pending.completed(119_999).is_none());
        let next = pending.completed(120_000).unwrap();
        next.flush(
            &ingestion,
            &store,
            Gate {
                min_probability: Some(0.2),
                ..gate
            },
            120_000,
        )
        .await;
        tokio::task::yield_now().await;
        let alerts = store.alerts(10);
        assert_eq!(alerts.len(), 2);
        assert!(alerts.iter().all(|a| a.decision().is_some()));
        assert_eq!(pending.count, 0);
        assert!(pending.completed(120_000).is_none());
    }
}
