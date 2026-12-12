use saltation_ids::{
    Bundle, SecurityWindowInput,
    correlation::{self, BankEvent, Reason, ScoredWindow, TrustedMapping, Verdict, Window},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

const MINUTE: i64 = 60_000;

#[derive(Deserialize)]
pub struct Event {
    pub sensor: String,
    pub source_host: String,
    pub observed_ms: i64,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Alert {
        sid: Option<u64>,
    },
    Connection {
        resp_h: String,
        resp_p: u16,
        orig_bytes: i64,
        resp_bytes: i64,
        duration: Option<f64>,
        conn_state: String,
    },
}

pub struct SecurityWindow<'a> {
    pub key: Window<'a>,
    pub input: SecurityWindowInput,
}

#[derive(Default)]
struct Counts<'a> {
    alerts: i64,
    flows: i64,
    failed: i64,
    sids: HashSet<u64>,
    ips: HashSet<&'a str>,
    ports: HashSet<u16>,
    orig: i64,
    resp: i64,
    durations: i64,
    sum: f64,
    max: Option<f64>,
}

pub fn aggregate(events: &[Event]) -> Result<Vec<SecurityWindow<'_>>, String> {
    let mut groups = BTreeMap::new();
    for event in events {
        let start = event
            .observed_ms
            .checked_sub(event.observed_ms.rem_euclid(MINUTE))
            .ok_or("invalid minute")?;
        if event.sensor.trim().is_empty()
            || event.source_host.trim().is_empty()
            || start.checked_add(MINUTE).is_none()
        {
            return Err("invalid window".into());
        }
        let key = (event.sensor.as_str(), event.source_host.as_str(), start);
        let c = groups.entry(key).or_insert_with(Counts::default);
        match &event.kind {
            Kind::Alert { sid } => {
                c.alerts += 1;
                c.sids.extend(sid);
            }
            Kind::Connection {
                resp_h,
                resp_p,
                orig_bytes,
                resp_bytes,
                duration,
                conn_state,
            } => {
                if *orig_bytes < 0 || *resp_bytes < 0 {
                    return Err("negative byte count".into());
                }
                c.flows += 1;
                c.ips.insert(resp_h);
                c.ports.insert(*resp_p);
                c.orig = c
                    .orig
                    .checked_add(*orig_bytes)
                    .ok_or("byte total overflow")?;
                c.resp = c
                    .resp
                    .checked_add(*resp_bytes)
                    .ok_or("byte total overflow")?;
                if matches!(conn_state.as_str(), "S0" | "REJ" | "RSTO") {
                    c.failed += 1;
                }
                if let Some(d) = *duration {
                    if !d.is_finite() || d < 0.0 {
                        return Err("invalid duration".into());
                    }
                    c.durations += 1;
                    c.sum += d;
                    c.max = Some(c.max.unwrap_or(d).max(d));
                }
            }
        }
    }
    Ok(groups
        .into_iter()
        .map(|((sensor, source_host, start_ms), c)| SecurityWindow {
            key: Window {
                sensor,
                source_host,
                start_ms,
            },
            input: SecurityWindowInput {
                alert_count_1m: c.alerts,
                connection_count_1m: c.flows,
                distinct_sid_count: c.sids.len() as i64,
                distinct_dst_ips: c.ips.len() as i64,
                distinct_dst_ports: c.ports.len() as i64,
                total_orig_bytes: c.orig,
                total_resp_bytes: c.resp,
                mean_duration: (c.durations > 0).then(|| c.sum / c.durations as f64),
                max_duration: c.max,
                failed_conn_ratio: c.failed as f64 / c.flows.max(1) as f64,
            },
        })
        .collect())
}

#[derive(Clone, Serialize)]
pub struct EvidenceBundle {
    pub schema: &'static str,
    pub alert_id: String,
    pub evidence_id: String,
    pub sensor: String,
    pub source_host: String,
    pub start_ms: i64,
    pub model_version: String,
    pub model_sha256: String,
    pub features: [f32; 12],
    pub attack_probability: f32,
    pub label: i64,
    pub correlation: Correlation,
}

#[derive(Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Correlation {
    Standalone,
    Correlated {
        advisory: &'static str,
        decision_ms: i64,
        policy_version: u32,
        #[serde(skip)]
        failed_login_ratio: Option<f64>,
        #[serde(skip)]
        transaction_score: Option<f64>,
        #[serde(skip)]
        reasons: Vec<Reason>,
    },
}

pub struct Detector(Bundle);
impl Detector {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Bundle::load(path).map(Self)
    }

    /// Supply only observations available at decision_ms, when this minute is scored.
    pub fn score(
        &self,
        minute: &SecurityWindow<'_>,
        decision_ms: i64,
        mappings: &[TrustedMapping<'_>],
        events: &[BankEvent<'_>],
    ) -> Result<EvidenceBundle, String> {
        let window = minute.key;
        if window.start_ms % MINUTE != 0
            || window.sensor.trim().is_empty()
            || window.source_host.trim().is_empty()
        {
            return Err("invalid window".into());
        }
        let end = window
            .start_ms
            .checked_add(MINUTE)
            .ok_or("invalid minute")?;
        if decision_ms < end {
            return Err("incomplete minute".into());
        }
        let features = minute.input.features()?;
        let score = self.0.score(&features)?;
        let ids = ScoredWindow {
            window,
            available_ms: decision_ms,
            attack_probability: score.attack_probability,
            label: score.label,
            alert_count: minute.input.alert_count_1m as u64,
            bundle_version: self.0.model_version(),
            model_sha256: self.0.model_sha256(),
        };
        let mut correlation = Correlation::Standalone;
        if !mappings.is_empty() && !events.is_empty() {
            let result = correlation::correlate(ids, decision_ms, mappings, events)
                .map_err(|e| format!("correlation: {e:?}"))?;
            if result.failed_login_ratio.is_some() || result.transaction_score.is_some() {
                correlation = Correlation::Correlated {
                    decision_ms,
                    policy_version: result.policy_version,
                    failed_login_ratio: result.failed_login_ratio,
                    transaction_score: result.transaction_score.map(|s| s.value),
                    reasons: result.reasons,
                    advisory: match result.verdict {
                        Verdict::Allow => "allow",
                        Verdict::StepUp => "step_up",
                        Verdict::Block => "block",
                    },
                };
            }
        }
        let key = serde_json::to_vec(&(window.sensor, window.source_host, window.start_ms))
            .map_err(|e| e.to_string())?;
        let digest = Sha256::digest(key);
        Ok(EvidenceBundle {
            schema: "saltation.evidence/1",
            alert_id: format!("alert-{digest:x}"),
            evidence_id: format!("evidence-{digest:x}"),
            sensor: window.sensor.into(),
            source_host: window.source_host.into(),
            start_ms: window.start_ms,
            model_version: ids.bundle_version.into(),
            model_sha256: ids.model_sha256.into(),
            features,
            attack_probability: score.attack_probability,
            label: score.label,
            correlation,
        })
    }
}
