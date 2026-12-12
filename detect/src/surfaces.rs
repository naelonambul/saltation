use crate::{
    decisions::{DecisionInput, DecisionScoreBundle},
    evidence::EvidenceBundle,
    gateway::{Failure, LlmGateway},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutDraft {
    components: Vec<Value>,
    explanation: Option<String>,
}

pub(crate) fn model(e: &EvidenceBundle, d: Option<&DecisionScoreBundle>) -> Value {
    let mut data = json!(DecisionInput::from(e));
    data["decision_status"] = json!(d.map_or("pending", |b| b.status));
    if let Some(b) = d {
        let decision = json!(b);
        for field in [
            "review_probability",
            "severity",
            "scenario",
            "scenario_confidence",
            "route",
        ] {
            if !decision[field].is_null() {
                data[field] = decision[field].clone();
            }
        }
    }
    data
}

pub(crate) fn template() -> Value {
    json!({"components":[
        {"id":"root","component":"Column","children":["status","risk","facts"]},
        {"id":"status","component":"Badge","value":{"@path":"/decision_status"}},
        {"id":"risk","component":"Metric","value":{"@path":"/attack_probability"}},
        {"id":"facts","component":"EvidenceList","value":{"@path":"/aggregates"}}
    ],"explanation":null})
}

fn validate(nodes: &[Value], data: &Value) -> Option<()> {
    if nodes.len() > 32 {
        return None;
    }
    let mut graph = HashMap::new();
    let mut status = false;
    for node in nodes {
        let id = node["id"].as_str()?;
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || node.as_object()?.len() != 3
        {
            return None;
        }
        let mut children = vec![];
        match node["component"].as_str()? {
            "Row" | "Column" => {
                for child in node["children"].as_array()? {
                    children.push(child.as_str()?);
                }
            }
            "Card" => children.push(node["child"].as_str()?),
            "Text"
                if matches!(
                    node["text"].as_str(),
                    Some("Alert overview" | "Evidence" | "Decision")
                ) => {}
            "Text"
                if node["text"] == json!({"@path":"/explanation"})
                    && data["explanation"].is_string() => {}
            kind => {
                let binding = &node["value"];
                let path = binding["@path"].as_str()?;
                if binding.as_object()?.len() != 1 || data.pointer(path).is_none() {
                    return None;
                }
                status |= kind == "Badge" && path == "/decision_status";
                match (kind, path) {
                    (
                        "Metric",
                        "/attack_probability"
                        | "/severity"
                        | "/review_probability"
                        | "/scenario_confidence",
                    )
                    | ("Badge", "/decision_status" | "/scenario" | "/route" | "/advisory")
                    | ("EvidenceList", "/aggregates" | "/reasons") => {}
                    _ => return None,
                }
            }
        }
        if graph.insert(id, children).is_some() {
            return None;
        }
    }
    let mut stack = vec![("root", 1)];
    let mut seen = HashSet::new();
    while let Some((id, depth)) = stack.pop() {
        if depth > 6 || !seen.insert(id) {
            return None;
        }
        stack.extend(graph.get(id)?.iter().map(|&child| (child, depth + 1)));
    }
    (status && seen.len() == nodes.len()).then_some(())
}

fn assemble(id: &str, mut data: Value, draft: LayoutDraft) -> Option<Value> {
    if let Some(reason) = draft.explanation {
        if !data["reasons"].as_array()?.contains(&json!(reason)) {
            return None;
        }
        data["explanation"] = json!(match reason.as_str() {
            "ids_anomaly" => "The detector flagged anomalous activity.",
            "snort_alert" => "Snort reported an alert.",
            "failed_login_ratio" => "Failed logins contributed to the alert.",
            "transaction_score" => "Transaction scoring contributed to the alert.",
            _ => return None,
        });
    }
    validate(&draft.components, &data)?;
    Some(json!([
        {"version":"1.0","createSurface":{"surfaceId":id,"catalogId":"saltation:analyst-v1"}},
        {"version":"1.0","updateComponents":{"surfaceId":id,"components":draft.components}},
        {"version":"1.0","updateDataModel":{"surfaceId":id,"path":"/","value":data}}
    ]))
}

pub(crate) fn fallback(id: &str, data: Value) -> Value {
    assemble(id, data, serde_json::from_value(template()).unwrap()).expect("valid built-in surface")
}

#[derive(Serialize)]
pub struct Surface {
    pub state: &'static str,
    pub revision: u64,
    pub provider: String,
    pub model: String,
    pub input_digest: String,
    pub reason: Option<Failure>,
    #[serde(skip)]
    pub envelope: Value,
}

impl Surface {
    pub(crate) async fn generate(
        id: &str,
        data: Value,
        gateway: &LlmGateway,
        revision: u64,
    ) -> Self {
        let (provider, model) = gateway.identity();
        let input = data.to_string();
        let input_digest = crate::gateway::digest(&input);
        let result = gateway.fetch(&input, &input_digest).await.and_then(|text| {
            let draft = serde_json::from_str(&text).map_err(|_| Failure::InvalidDraft)?;
            assemble(id, data.clone(), draft).ok_or(Failure::InvalidDraft)
        });
        let (state, reason, envelope) = match result {
            Ok(value) => ("complete", None, value),
            Err(error) => ("fallback", Some(error), fallback(id, data)),
        };
        Self {
            state,
            revision,
            provider: provider.into(),
            model: model.into(),
            input_digest,
            reason,
            envelope,
        }
    }
}
