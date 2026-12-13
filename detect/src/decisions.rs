use crate::evidence::{Correlation, EvidenceBundle};
use saltation_ids::{correlation::Reason, features::FEATURES};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, net::SocketAddr, time::Duration};

const RUBRIC: &str = "triage-v1";
pub(crate) const MODEL: &str = "gpt-6-luna";
pub(crate) const QWEN: &str = "uncle-vlad/qwen3.5-4b-decision-GGUF/model-Q8_0.gguf";
pub(crate) const OPTIONS: [&str; 9] = [
    "A",
    "B",
    "C",
    "D",
    "E",
    "F",
    "G",
    "other",
    "insufficient_evidence",
];
const DESCRIPTIONS: [&str; 9] = [
    "account takeover",
    "voice-phishing victim",
    "mule",
    "structuring",
    "velocity or amount",
    "time or location",
    "foreign card misuse",
    "other scenario",
    "required history absent",
];
pub(crate) const LEVELS: [&str; 5] = [
    "no action",
    "weak anomaly",
    "suspicious",
    "corroborated",
    "critical",
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionInput {
    rubric_version: String,
    aggregates: BTreeMap<String, f32>,
    attack_probability: f32,
    advisory: String,
    failed_login_ratio: Option<f64>,
    transaction_score: Option<f64>,
    reasons: Vec<String>,
}

impl From<&EvidenceBundle> for DecisionInput {
    fn from(e: &EvidenceBundle) -> Self {
        let mut input = Self {
            rubric_version: RUBRIC.into(),
            aggregates: FEATURES
                .map(String::from)
                .into_iter()
                .zip(e.features)
                .collect(),
            attack_probability: e.attack_probability,
            advisory: "standalone".into(),
            failed_login_ratio: None,
            transaction_score: None,
            reasons: vec![],
        };
        if let Correlation::Correlated {
            advisory,
            failed_login_ratio,
            transaction_score,
            reasons,
            ..
        } = &e.correlation
        {
            input.advisory = match *advisory {
                "allow" | "step_up" | "block" => *advisory,
                _ => "unknown",
            }
            .into();
            input.failed_login_ratio = *failed_login_ratio;
            input.transaction_score = *transaction_score;
            for (reason, name) in [
                (Reason::IdsAnomaly, "ids_anomaly"),
                (Reason::SnortAlert, "snort_alert"),
                (Reason::FailedLoginRatio, "failed_login_ratio"),
                (Reason::TransactionScore, "transaction_score"),
            ] {
                if reasons.contains(&reason) {
                    input.reasons.push(name.into());
                }
            }
        }
        input
    }
}

impl DecisionInput {
    pub(crate) fn valid(&self) -> bool {
        self.rubric_version == RUBRIC
            && self.aggregates.len() == 12
            && FEATURES.iter().all(|k| {
                self.aggregates
                    .get(*k)
                    .is_some_and(|v| v.is_finite() && *v >= 0.)
            })
            && (0.0..=1.).contains(&self.attack_probability)
            && self.failed_login_ratio.is_none_or(probability)
            && self.transaction_score.is_none_or(f64::is_finite)
            && self.aggregates["failed_conn_ratio"] <= 1.
            && ["mean_duration_missing", "max_duration_missing"]
                .iter()
                .all(|k| matches!(self.aggregates[*k], 0.0 | 1.0))
            && matches!(
                self.advisory.as_str(),
                "standalone" | "allow" | "step_up" | "block"
            )
            && self.reasons.len() <= 4
            && self.reasons.iter().all(|r| {
                matches!(
                    r.as_str(),
                    "ids_anomaly" | "snort_alert" | "failed_login_ratio" | "transaction_score"
                )
            })
    }
}

pub(crate) fn request(qwen: bool, input: &str) -> Value {
    let review = "Does this warrant analyst review?";
    let scenario = "Select scenario. Prefer insufficient_evidence when required history is absent.";
    let severity = "Rate severity from 0 to 4.";
    let options = OPTIONS.into_iter().zip(DESCRIPTIONS);
    if qwen {
        let criteria = options.collect::<BTreeMap<_, _>>();
        json!({
            "state": input,
            "questions": {
                "review": {"type":"noul", "instructions":review},
                "scenario": {"type":"choice", "instructions":scenario, "criteria":criteria},
                "severity": {"type":"score", "instructions":severity, "criteria":LEVELS}
            }
        })
    } else {
        let choices = options
            .map(|(value, description)| json!({"value":value,"description":description}))
            .collect::<Vec<_>>();
        let levels = LEVELS
            .iter()
            .enumerate()
            .map(|(i, d)| json!({"label":i.to_string(),"description":d}))
            .collect::<Vec<_>>();
        json!({
            "model": MODEL, "input": input,
            "questions": [
                {"type":"predicate", "name":"review", "instructions":review},
                {"type":"choice", "name":"scenario", "instructions":scenario, "choices":choices},
                {"type":"score", "name":"severity", "instructions":severity, "levels":levels}
            ]
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Observe,
    Review,
    UrgentReview,
}

pub fn minimum(e: &EvidenceBundle) -> Route {
    match e.correlation {
        Correlation::Correlated {
            advisory: "block", ..
        } => Route::UrgentReview,
        Correlation::Standalone
        | Correlation::Correlated {
            advisory: "step_up",
            ..
        } => Route::Review,
        _ => Route::Observe,
    }
}

pub fn promote(floor: Route, severity: f64, review: f64) -> Route {
    if severity >= 3.5 && review >= 0.90 {
        Route::UrgentReview
    } else if severity >= 2.0 || review >= 0.70 {
        floor.max(Route::Review)
    } else {
        floor
    }
}

#[derive(Serialize)]
pub struct DecisionScoreBundle {
    schema: &'static str,
    evidence_id: String,
    rubric_version: &'static str,
    policy_version: &'static str,
    provider: &'static str,
    model: &'static str,
    mode: &'static str,
    api_version: &'static str,
    input_digest: String,
    attempt_id: String,
    pub status: &'static str,
    pub reason: Option<&'static str>,
    pub review_probability: Option<f64>,
    pub scenario: Option<String>,
    pub scenario_confidence: Option<f64>,
    pub severity: Option<f64>,
    scenario_probabilities: Option<BTreeMap<String, f64>>,
    severity_probabilities: Option<[f64; 5]>,
    pub route: Route,
    pub shadow_route: Option<Route>,
}

#[derive(Default)]
pub enum DecisionScorer {
    #[default]
    Mock,
    Qwen(SocketAddr),
    OpenAI(SocketAddr),
    LiveOpenAI {
        key: String,
        approved_synthetic_digest: Option<String>,
    },
}

pub struct Policy {
    pub shadow_promotions: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            shadow_promotions: true,
        }
    }
}

type Result<T> = std::result::Result<T, &'static str>;

fn approved(key: &str, expected: Option<&str>, digest: &str) -> Result<()> {
    if let Some(expected) = expected
        && expected != digest
    {
        return Err("unapproved_input");
    }
    if key.trim().is_empty() {
        return Err("unauthorized");
    }
    Ok(())
}

impl DecisionScorer {
    async fn fetch(&self, input: &str, digest: &str) -> Result<Assessment> {
        let qwen = matches!(self, Self::Qwen(_));
        let url = match self {
            Self::Mock => {
                return validate(
                    crate::mock::fixture(false, "success")
                        .to_string()
                        .as_bytes(),
                    false,
                );
            }
            Self::Qwen(a) | Self::OpenAI(a) if !a.ip().is_loopback() => return Err("destination"),
            Self::Qwen(a) => format!("http://{a}/v1/systemone"),
            Self::OpenAI(a) => format!("http://{a}/v1/decisions"),
            Self::LiveOpenAI {
                key,
                approved_synthetic_digest,
            } => {
                approved(key, approved_synthetic_digest.as_deref(), digest)?;
                "https://api.openai.com/v1/decisions".into()
            }
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "transport")?;
        let mut req = client.post(url).json(&request(qwen, input));
        if let Self::LiveOpenAI { key, .. } = self {
            req = req.bearer_auth(key);
        }
        let error = |e: reqwest::Error| {
            if e.is_timeout() {
                "timeout"
            } else {
                "transport"
            }
        };
        let mut response = req.send().await.map_err(error)?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 => "unauthorized",
                429 => "rate_limited",
                _ => "http_error",
            });
        }
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(error)? {
            if bytes.len() + chunk.len() > 65536 {
                return Err("oversize");
            }
            bytes.extend_from_slice(&chunk);
        }
        validate(&bytes, qwen)
    }

    pub async fn score(&self, e: &EvidenceBundle, policy: &Policy) -> DecisionScoreBundle {
        let (provider, model, mode, api_version) = match self {
            Self::Mock => ("mock", "fixed", "mock", "mock-v1"),
            Self::Qwen(_) => ("qwen", QWEN, "local", "v1/systemone"),
            Self::OpenAI(_) => ("openai", MODEL, "local", "v1/decisions"),
            Self::LiveOpenAI { .. } => ("openai", MODEL, "live", "v1/decisions"),
        };
        let projection = DecisionInput::from(e);
        let input = serde_json::to_string(&projection).unwrap();
        let input_digest = format!("{:x}", Sha256::digest(&input));
        let floor = minimum(e);
        let mut bundle = DecisionScoreBundle {
            schema: "saltation.decision-score/1",
            evidence_id: e.evidence_id.clone(),
            rubric_version: RUBRIC,
            policy_version: "route-v1",
            provider,
            model,
            mode,
            api_version,
            attempt_id: format!("{}-{provider}-{mode}-{input_digest}-1", e.evidence_id),
            input_digest,
            route: floor,
            shadow_route: None,
            status: "fallback",
            reason: None,
            review_probability: None,
            scenario: None,
            scenario_confidence: None,
            severity: None,
            scenario_probabilities: None,
            severity_probabilities: None,
        };
        let result = if projection.valid() {
            self.fetch(&input, &bundle.input_digest).await
        } else {
            Err("invalid_input")
        };
        match result {
            Err(reason) => bundle.reason = Some(reason),
            Ok(a) => {
                let route = promote(floor, a.score, a.review);
                if policy.shadow_promotions {
                    bundle.shadow_route = Some(route);
                } else {
                    bundle.route = route;
                }
                bundle.status = "complete";
                bundle.review_probability = Some(a.review);
                bundle.scenario_confidence = Some(a.confidence);
                bundle.scenario = Some(a.choice);
                bundle.severity = Some(a.score);
                bundle.scenario_probabilities = Some(a.options);
                bundle.severity_probabilities = Some(a.levels);
            }
        }
        bundle
    }
}

struct Assessment {
    review: f64,
    choice: String,
    confidence: f64,
    options: BTreeMap<String, f64>,
    score: f64,
    levels: [f64; 5],
    score_confidence: f64,
}

fn probability(p: f64) -> bool {
    (0.0..=1.).contains(&p)
}
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.0001
}
fn distribution<'a>(mut values: impl Iterator<Item = &'a f64> + Clone) -> bool {
    values.clone().all(|&p| probability(p)) && close(values.by_ref().sum(), 1.)
}

fn validate(bytes: &[u8], qwen: bool) -> Result<Assessment> {
    // Serde also accepts positional arrays for structs. Only the OpenAI answers
    // and its two distributions may be arrays, all three required by their types.
    fn arrays(value: &Value) -> usize {
        match value {
            Value::Array(items) => 1 + items.iter().map(arrays).sum::<usize>(),
            Value::Object(fields) => fields.values().map(arrays).sum(),
            _ => 0,
        }
    }
    if arrays(&serde_json::from_slice(bytes).map_err(|_| "invalid_response")?)
        != if qwen { 0 } else { 3 }
    {
        return Err("invalid_response");
    }
    let a = if qwen { clef(bytes) } else { openai(bytes) }.ok_or("invalid_response")?;
    let selected = *a.options.get(&a.choice).ok_or("invalid_response")?;
    let expected = a.levels.iter().enumerate().map(|(i, p)| i as f64 * p).sum();
    if !probability(a.review)
        || !probability(a.confidence)
        || !probability(a.score_confidence)
        || a.options.len() != OPTIONS.len()
        || OPTIONS.iter().any(|k| !a.options.contains_key(*k))
        || !distribution(a.options.values())
        || !distribution(a.levels.iter())
        || a.options.values().any(|p| *p > selected)
        || !(0.0..=4.).contains(&a.score)
        || !close(a.score, expected)
    {
        return Err("invalid_response");
    }
    Ok(a)
}

// Deserialize directly from bytes so duplicate object fields cannot be overwritten.
macro_rules! wire {
    ($name:ident { $($field:ident:$ty:ty),* }) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct $name { $($field:$ty),* }
    };
}
wire!(Prediction {
    value: String,
    probability: f64
});
wire!(Level {
    value: usize,
    label: String,
    probability: f64
});
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Predicate {
        name: String,
        probability: f64,
    },
    Choice {
        name: String,
        choice: String,
        confidence: f64,
        probabilities: [Prediction; 9],
    },
    Score {
        name: String,
        score: f64,
        confidence: f64,
        probabilities: [Level; 5],
    },
}

#[allow(dead_code)]
mod usage {
    use serde::Deserialize;
    wire!(Input {
        cached_tokens: u32,
        cache_write_tokens: u32
    });
    wire!(Output {
        reasoning_tokens: u32
    });
    wire!(Usage {
        input_tokens: u32,
        output_tokens: u32,
        total_tokens: u32,
        input_tokens_details: Input,
        output_tokens_details: Output
    });
    wire!(Local {
        input_tokens: u32,
        output_tokens: u32
    });
}

fn openai(bytes: &[u8]) -> Option<Assessment> {
    wire!(Response {
        model: String,
        answers: [Answer; 3],
        usage: usage::Usage
    });
    let response: Response = serde_json::from_slice(bytes).ok()?;
    let _ = response.usage;
    if response.model != MODEL {
        return None;
    }
    let (mut review, mut scenario, mut severity) = (None, None, None);
    for answer in response.answers {
        match answer {
            Answer::Predicate { name, probability } if name == "review" => {
                review = Some(probability)
            }
            Answer::Choice {
                name,
                choice,
                confidence,
                probabilities,
            } if name == "scenario" => scenario = Some((choice, confidence, probabilities)),
            Answer::Score {
                name,
                score,
                confidence,
                probabilities,
            } if name == "severity" => severity = Some((score, confidence, probabilities)),
            _ => return None,
        }
    }
    let (choice, confidence, predictions) = scenario?;
    let (score, score_confidence, values) = severity?;
    let mut levels = [f64::NAN; 5];
    for p in values {
        if p.label != p.value.to_string() {
            return None;
        }
        *levels.get_mut(p.value)? = p.probability;
    }
    Some(Assessment {
        review: review?,
        choice,
        confidence,
        options: predictions
            .into_iter()
            .map(|p| (p.value, p.probability))
            .collect(),
        score,
        levels,
        score_confidence,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Five<T> {
    #[serde(rename = "0")]
    zero: T,
    #[serde(rename = "1")]
    one: T,
    #[serde(rename = "2")]
    two: T,
    #[serde(rename = "3")]
    three: T,
    #[serde(rename = "4")]
    four: T,
}
impl<T> Five<T> {
    fn array(self) -> [T; 5] {
        [self.zero, self.one, self.two, self.three, self.four]
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "UPPERCASE")]
struct Choices {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
    g: f64,
    #[serde(rename = "other")]
    other: f64,
    #[serde(rename = "insufficient_evidence")]
    insufficient_evidence: f64,
}

fn clef(bytes: &[u8]) -> Option<Assessment> {
    wire!(Review {
        r#type: String,
        noul: f64
    });
    wire!(Scenario {
        r#type: String,
        choice: String,
        confidence: f64,
        probabilities: Choices
    });
    wire!(Severity{r#type:String,score:f64,confidence:f64,probabilities:Five<f64>,legend:Five<String>});
    wire!(Answers {
        review: Review,
        scenario: Scenario,
        severity: Severity
    });
    wire!(Response {
        model: String,
        answers: Answers,
        usage: usage::Local
    });
    let response: Response = serde_json::from_slice(bytes).ok()?;
    let _ = response.usage;
    let Answers {
        review,
        scenario,
        severity,
    } = response.answers;
    if response.model != QWEN
        || review.r#type != "noul"
        || scenario.r#type != "choice"
        || severity.r#type != "score"
        || severity.legend.array() != LEVELS
    {
        return None;
    }
    let options: BTreeMap<String, f64> =
        serde_json::from_value(json!(scenario.probabilities)).ok()?;
    let confidence = *options.get(&scenario.choice)?;
    // Clef measures confidence above uniform chance.
    let uniform = 1.0 / OPTIONS.len() as f64;
    if !probability(scenario.confidence)
        || !close(scenario.confidence, (confidence - uniform) / (1. - uniform))
    {
        return None;
    }
    Some(Assessment {
        review: review.noul,
        choice: scenario.choice,
        confidence,
        options,
        score: severity.score,
        levels: severity.probabilities.array(),
        score_confidence: severity.confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_approval() {
        assert_eq!(approved("key", Some("a"), "b"), Err("unapproved_input"));
        assert_eq!(approved("key", Some("a"), "a"), Ok(()));
        for digest in ["a", "b"] {
            assert_eq!(approved("key", None, digest), Ok(()));
        }
        for key in ["", "  "] {
            assert_eq!(approved(key, None, "a"), Err("unauthorized"));
        }
    }

    #[test]
    fn malformed_wire_values() {
        for qwen in [true, false] {
            let response = crate::mock::fixture(qwen, "success").to_string();
            let field = if qwen { "noul" } else { "probability" };
            let key = format!(r#""{field}":0.9"#);
            for replacement in [
                format!("{key},{key}"),
                format!(r#""{field}":1e999"#),
                format!(r#""{field}":1.01"#),
                format!(r#""{field}":"probably""#),
            ] {
                assert!(validate(response.replace(&key, &replacement).as_bytes(), qwen).is_err());
            }
        }
        let mut response = crate::mock::fixture(true, "success");
        response["answers"]["severity"]["probabilities"] = json!([0, 0, 0, 0.5, 0.5]);
        assert!(validate(response.to_string().as_bytes(), true).is_err());
    }
}
