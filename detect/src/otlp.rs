use crate::evidence::{Event, Kind};
use chrono::{DateTime, Datelike, NaiveDateTime};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

fn string(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn labels(container: &Value) -> Option<HashMap<&str, &str>> {
    let mut labels = HashMap::new();
    let mut keys = HashSet::new();
    if let Some(attributes) = container.get("attributes") {
        for attr in attributes.as_array()? {
            let key = attr["key"].as_str()?;
            let value = &attr["value"];
            if !keys.insert(key) || value.as_object()?.len() != 1 {
                return None;
            }
            if matches!(key, "job" | "sensor" | "log_type") {
                labels.insert(key, string(&value["stringValue"])?);
            }
        }
    }
    Some(labels)
}

fn valid_timestamp(raw: &str, ingest_us: i64) -> bool {
    let Some(now) = DateTime::from_timestamp_micros(ingest_us) else {
        return false;
    };
    [now.year(), now.year() - 1].into_iter().any(|year| {
        let stamp = format!("{year}/{raw}");
        let format = "%Y/%m/%d-%H:%M:%S%.6f";
        NaiveDateTime::parse_from_str(&stamp, format).is_ok_and(|t| {
            t.format(format).to_string() == stamp
                && t.and_utc().timestamp_micros() <= ingest_us
                && ingest_us - t.and_utc().timestamp_micros() <= 86_400_000_000
        })
    })
}

fn decode(
    record: &Value,
    resource: &HashMap<&str, &str>,
    ingest_us: i64,
) -> Option<(Event, [u8; 32])> {
    let attrs = labels(record)?;
    let label = |key: &str| match (attrs.get(key), resource.get(key)) {
        (Some(a), Some(b)) if a != b => None,
        (a, b) => a.or(b).copied(),
    };
    let job = label("job")?;
    let sensor = label("sensor")?.to_owned();
    if record["body"].as_object()?.len() != 1 {
        return None;
    }
    let raw = record["body"]["stringValue"].as_str()?;
    let body: Value = serde_json::from_str(raw).ok()?;
    let text = |key: &str| string(&body[key]);
    let integer = |key: &str| body[key].as_i64().filter(|v| *v >= 0);
    let port = |key: &str| u16::try_from(integer(key)?).ok();
    text("proto")?;
    for key in ["service", "action", "msg"] {
        if !body[key].is_null() {
            text(key)?;
        }
    }
    let stream = label("log_type")?;
    let fields: &[&str] = match stream {
        "alert" => &[
            "timestamp",
            "src_addr",
            "src_port",
            "dst_addr",
            "dst_port",
            "gid",
            "sid",
            "rev",
            "action",
            "msg",
        ],
        "conn" => &[
            "ts",
            "uid",
            "id.orig_h",
            "id.orig_p",
            "id.resp_h",
            "id.resp_p",
            "duration",
            "orig_bytes",
            "resp_bytes",
            "conn_state",
        ],
        _ => return None,
    };
    if body
        .as_object()?
        .keys()
        .any(|k| !matches!(k.as_str(), "proto" | "service") && !fields.contains(&k.as_str()))
    {
        return None;
    }
    let (source_host, kind) = if stream == "alert" {
        if !valid_timestamp(text("timestamp")?, ingest_us) {
            return None;
        }
        text("dst_addr")?;
        port("src_port")?;
        port("dst_port")?;
        for key in ["gid", "sid", "rev"] {
            if !body[key].is_null() {
                integer(key)?;
            }
        }
        (
            text("src_addr")?,
            Kind::Alert {
                sid: body["sid"].as_u64(),
            },
        )
    } else {
        if !(-62135596800.0..253402300800.0).contains(&body["ts"].as_f64()?) {
            return None;
        }
        if text("uid").is_none() {
            integer("uid")?;
        }
        port("id.orig_p")?;
        (
            text("id.orig_h")?,
            Kind::Connection {
                resp_h: text("id.resp_h")?.into(),
                resp_p: port("id.resp_p")?,
                orig_bytes: integer("orig_bytes")?,
                resp_bytes: integer("resp_bytes")?,
                duration: Some(body["duration"].as_f64().filter(|d| *d >= 0.0)?),
                conn_state: text("conn_state")?.into(),
            },
        )
    };
    // Silver groups by bronze ingest_ts, independently of the device's event time.
    let identity = serde_json::to_vec(&(job, stream, &sensor, raw)).ok()?;
    Some((
        Event {
            sensor,
            source_host: source_host.into(),
            observed_ms: ingest_us.div_euclid(1000),
            kind,
        },
        Sha256::digest(identity).into(),
    ))
}

pub(crate) fn parse_unique(
    payload: &[u8],
    ingest_us: i64,
    seen: &mut HashSet<[u8; 32]>,
) -> Vec<Event> {
    let mut events = Vec::new();
    let Ok(envelope) = serde_json::from_slice::<Value>(payload) else {
        eprintln!("Kafka: malformed OTLP JSON");
        return events;
    };
    fn items(value: &Value) -> &[Value] {
        value.as_array().map(Vec::as_slice).unwrap_or_default()
    }
    let mut skipped = 0;
    for resource in items(&envelope["resourceLogs"]) {
        let attrs = labels(&resource["resource"]);
        for scope in items(&resource["scopeLogs"]) {
            for record in items(&scope["logRecords"]) {
                match attrs.as_ref().and_then(|a| decode(record, a, ingest_us)) {
                    Some((event, id)) => {
                        if seen.insert(id) {
                            events.push(event);
                        }
                    }
                    None => skipped += 1,
                }
            }
        }
    }
    if skipped > 0 || seen.is_empty() {
        eprintln!("Kafka: empty or invalid OTLP batch, skipped {skipped} records");
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(payload: &[u8], us: i64) -> Vec<Event> {
        parse_unique(payload, us, &mut HashSet::new())
    }

    const INGEST_US: i64 = 1_767_225_600_123_456; // 2026-01-01 UTC

    fn attr(key: &str, value: &str) -> Value {
        json!({"key":key,"value":{"stringValue":value}})
    }

    fn record(stream: &str, body: Value) -> Value {
        json!({"attributes":[attr("log_type",stream)],"body":{"stringValue":body.to_string()}})
    }

    fn payload(records: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({"resourceLogs":[{
            "resource":{"attributes":[attr("sensor","oci-bank"),attr("job","snort")]},
            "scopeLogs":[{"logRecords":[{}]},{"logRecords":records}]
        }]}))
        .unwrap()
    }

    fn alert() -> Value {
        json!({"timestamp":"12/31-23:59:59.123456","proto":"TCP","src_addr":"a",
            "src_port":123,"dst_addr":"b","dst_port":443,"sid":7,"rev":1,"gid":1,
            "action":"allow","msg":"probe","service":"unknown"})
    }

    fn conn() -> Value {
        json!({"ts":123.456,"uid":123,"id.orig_h":"a","id.orig_p":123,"id.resp_h":"b",
            "id.resp_p":443,"proto":"tcp","duration":0.25,"orig_bytes":10,"resp_bytes":20,"conn_state":"REJ"})
    }

    #[test]
    fn mixed_scopes_use_ingestion_time_even_across_new_year() {
        let mut flow = record("conn", conn());
        flow["attributes"]
            .as_array_mut()
            .unwrap()
            .push(attr("sensor", "oci-bank"));
        let events = parse(&payload(vec![record("alert", alert()), flow]), INGEST_US);
        assert_eq!(events.len(), 2);
        for e in &events {
            assert_eq!(e.observed_ms, INGEST_US / 1000);
            assert_eq!(e.sensor, "oci-bank");
            assert_eq!(e.source_host, "a");
        }
        assert!(matches!(events[0].kind, Kind::Alert { sid: Some(7) }));
        assert!(
            matches!(&events[1].kind,Kind::Connection{resp_h,resp_p:443,orig_bytes:10,resp_bytes:20,duration:Some(0.25),conn_state} if resp_h=="b" && conn_state=="REJ")
        );
    }

    #[test]
    fn bad_payloads_and_records_do_not_hide_valid_neighbors() {
        assert!(parse(b"{", INGEST_US).is_empty());
        assert!(parse(b"null", INGEST_US).is_empty());
        let mut conflict = record("alert", alert());
        conflict["attributes"]
            .as_array_mut()
            .unwrap()
            .push(attr("sensor", "other"));
        let mut records = vec![
            conflict,
            record("unknown", conn()),
            json!({"body":{"stringValue":"{"}}),
        ];
        for stamp in [
            "12/30-00:00:00.000000",
            "01/01-00:00:00.123457",
            "01/01-00:00:00.1",
            "invalid",
        ] {
            let mut bad = alert();
            bad["timestamp"] = json!(stamp);
            records.push(record("alert", bad));
        }
        for (key, value) in [
            ("orig_bytes", json!(-1)),
            ("id.resp_p", json!(65536)),
            ("uid", json!(" ")),
            ("duration", json!("1")),
            ("extra", json!(1)),
        ] {
            let mut bad = conn();
            bad[key] = value;
            records.push(record("conn", bad));
        }
        let mut good = conn();
        good["uid"] = json!("abc");
        records.push(record("conn", good));
        assert_eq!(parse(&payload(records), INGEST_US).len(), 1);
    }
}
