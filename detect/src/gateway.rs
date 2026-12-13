use crate::decisions::MODEL;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

pub enum LlmGateway {
    Mock,
    OpenAIResponses(SocketAddr),
    LiveOpenAIResponses {
        key: String,
        approved_synthetic_digest: Option<String>,
    },
    OpenAICompat {
        provider: String,
        model: String,
        base_url: String,
        live: Option<Approval>,
    },
}

pub struct Approval {
    pub key: String,
    pub approved_synthetic_digest: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Destination,
    UnapprovedInput,
    Unauthorized,
    RateLimited,
    Server,
    Http,
    Transport,
    Timeout,
    Oversize,
    InvalidJson,
    Truncated,
    InvalidDraft,
}

pub(crate) fn digest(input: &str) -> String {
    format!("{:x}", Sha256::digest(input))
}

// Keep the ordered properties out of Value all the way to reqwest's serializer.
#[derive(Serialize)]
struct Properties {
    id: Value,
    component: Value,
    #[serde(flatten)]
    field: Value,
}

#[derive(Serialize)]
struct Object<T> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
    required: Vec<String>,
    properties: T,
}

#[derive(Serialize)]
#[serde(untagged)]
enum DraftProperties {
    Standard {
        components: Components,
        explanation: Value,
    },
    Local {
        explanation: Value,
        components: Components,
    },
}

#[derive(Serialize)]
struct Components {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "minItems", skip_serializing_if = "Option::is_none")]
    min_items: Option<usize>,
    #[serde(rename = "maxItems")]
    max_items: usize,
    items: Items,
}

#[derive(Serialize)]
struct Items {
    #[serde(rename = "anyOf")]
    any_of: Vec<Object<Properties>>,
}

#[derive(Serialize)]
struct Format {
    #[serde(flatten)]
    metadata: Value,
    schema: Object<DraftProperties>,
}

#[derive(Serialize)]
struct RequestBody {
    #[serde(flatten)]
    parameters: Value,
    #[serde(flatten)]
    output: Output,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Output {
    Text {
        format: Format,
    },
    ResponseFormat {
        r#type: &'static str,
        json_schema: Format,
    },
}

const REASONS: [&str; 4] = [
    "ids_anomaly",
    "snort_alert",
    "failed_login_ratio",
    "transaction_score",
];

struct Local {
    data: Value,
    reasons: Vec<&'static str>,
}

impl Local {
    fn leaves(&self) -> Vec<&'static str> {
        let mut leaves = vec!["s Badge /decision_status"];
        if !self.data["route"].is_null() {
            leaves.push("r Badge /route");
        }
        leaves.push("a Metric /attack_probability");
        if !self.data["severity"].is_null() {
            leaves.push("v Metric /severity");
        }
        leaves.push("f EvidenceList /aggregates");
        if !self.reasons.is_empty() {
            leaves.push("x Text /explanation");
        }
        leaves
    }

    fn prompt(&self) -> String {
        let leaves = self.leaves();
        let explanation = if self.reasons.is_empty() {
            "null"
        } else {
            "one reason ID from reasons"
        };
        let ids: Vec<_> = leaves.iter().map(|leaf| &leaf[..1]).collect();
        format!(
            "Return one minified JSON LayoutDraft. Write explanation first ({explanation}), then components. The first array element must be {{\"id\":\"root\",\"component\":\"Column\",\"children\":{}}}. Add each leaf exactly once in order (id component @path): {}. No other components. No whitespace.",
            json!(ids),
            leaves.join(", ")
        )
    }
}

fn schema(local: Option<&Local>) -> Object<DraftProperties> {
    let catalog: Value =
        serde_json::from_str(include_str!("../../contracts/catalogs/analyst-v1.json")).unwrap();
    let leaves = local.map(Local::leaves);
    let mut variants = vec![];
    for kind in [
        "Column",
        "Row",
        "Card",
        "Text",
        "Metric",
        "Badge",
        "EvidenceList",
    ] {
        let fields = &catalog["components"][kind];
        let (field, spec) = fields.as_object().unwrap().iter().next().unwrap();
        let mut spec = spec.clone();
        if let (Some(local), Some(leaves)) = (local, &leaves) {
            match kind {
                "Text" if local.reasons.is_empty() => continue,
                "Text" => spec["anyOf"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|branch| branch["type"] == "object"),
                "Metric" | "Badge" => spec.as_array_mut().unwrap().retain(|path| {
                    leaves
                        .iter()
                        .any(|leaf| leaf.split_whitespace().last() == path.as_str())
                }),
                _ => {}
            }
        }
        let spec = if spec.is_array() {
            json!({"type":"object","additionalProperties":false,"required":["@path"],"properties":{"@path":{"type":"string","enum":spec}}})
        } else {
            spec
        };
        variants.push(Object {
            kind: "object",
            additional_properties: false,
            required: vec!["id".into(), "component".into(), field.clone()],
            properties: Properties {
                id: json!({"type":"string"}),
                component: json!({"type":"string","enum":[kind]}),
                field: json!({(field):spec}),
            },
        });
    }
    let count = leaves.map(|items| 1 + items.len());
    let components = Components {
        kind: "array",
        min_items: count,
        max_items: count.unwrap_or(32),
        items: Items { any_of: variants },
    };
    let (required, properties) = if let Some(local) = local {
        let explanation = if local.reasons.is_empty() {
            json!({"enum":[null]})
        } else {
            json!({"enum":local.reasons})
        };
        (
            ["explanation", "components"],
            DraftProperties::Local {
                explanation,
                components,
            },
        )
    } else {
        (
            ["components", "explanation"],
            DraftProperties::Standard {
                components,
                explanation: json!({"type":["string","null"],"enum":[null,"ids_anomaly","snort_alert","failed_login_ratio","transaction_score"]}),
            },
        )
    };
    Object {
        kind: "object",
        additional_properties: false,
        required: required.map(String::from).into(),
        properties,
    }
}

fn transport(e: reqwest::Error) -> Failure {
    if e.is_timeout() {
        Failure::Timeout
    } else {
        Failure::Transport
    }
}

fn approved(key: &str, expected: Option<&str>, digest: &str) -> Result<(), Failure> {
    if let Some(expected) = expected
        && expected != digest
    {
        return Err(Failure::UnapprovedInput);
    }
    if key.trim().is_empty() {
        return Err(Failure::Unauthorized);
    }
    Ok(())
}

impl LlmGateway {
    pub(crate) fn identity(&self) -> (&str, &str) {
        match self {
            Self::Mock => ("mock", "fixed"),
            Self::OpenAICompat {
                provider, model, ..
            } => (provider, model),
            _ => ("openai", MODEL),
        }
    }

    pub(crate) async fn fetch(&self, input: &str, hash: &str) -> Result<String, Failure> {
        let (url, key) = match self {
            Self::Mock => return Ok(crate::surfaces::template().to_string()),
            Self::OpenAIResponses(a) => {
                if !a.ip().is_loopback() {
                    return Err(Failure::Destination);
                }
                (format!("http://{a}/v1/responses"), None)
            }
            Self::LiveOpenAIResponses {
                key,
                approved_synthetic_digest,
            } => {
                approved(key, approved_synthetic_digest.as_deref(), hash)?;
                ("https://api.openai.com/v1/responses".into(), Some(key))
            }
            Self::OpenAICompat { base_url, live, .. } => {
                let mut url = reqwest::Url::parse(base_url).map_err(|_| Failure::Destination)?;
                if url.query().is_some()
                    || url.fragment().is_some()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(Failure::Destination);
                }
                let key = if let Some(a) = live {
                    approved(&a.key, a.approved_synthetic_digest.as_deref(), hash)?;
                    if url.scheme() != "https" {
                        return Err(Failure::Destination);
                    }
                    Some(&a.key)
                } else {
                    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
                    if !matches!(url.scheme(), "http" | "https")
                        || !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                    {
                        return Err(Failure::Destination);
                    }
                    None
                };
                let path = url.path().trim_end_matches('/');
                let prefix = if path.is_empty() { "/v1" } else { path };
                url.set_path(&format!("{prefix}/chat/completions"));
                (url.into(), key)
            }
        };
        let instructions = "Design an analyst layout tree with a Column or Row at id `root`, depth <= 6. \
            Use unique IDs, no cycles, and make every component reachable from `root`. \
            Use only available paths. Include a Badge bound to /decision_status. \
            Choose explanation from reasons or null. Set explanation to null when reasons is empty. \
            Bind Text to /explanation only when explanation is non-null.";
        let compat = matches!(self, Self::OpenAICompat { .. });
        let local = if matches!(self, Self::OpenAICompat{provider,..} if provider=="llama") {
            let data: Value = serde_json::from_str(input).map_err(|_| Failure::InvalidJson)?;
            let reasons = REASONS
                .into_iter()
                .filter(|id| {
                    data["reasons"]
                        .as_array()
                        .is_some_and(|values| values.iter().any(|v| v == *id))
                })
                .collect();
            Some(Local { data, reasons })
        } else {
            None
        };
        let mut format = Format {
            metadata: json!({"name":"LayoutDraft","strict":true}),
            schema: schema(local.as_ref()),
        };
        let body = if compat {
            let mut parameters = json!({"model":self.identity().1,"messages":[{"role":"system","content":instructions},{"role":"user","content":input}]});
            if let Some(local) = local {
                parameters["messages"][0]["content"] = json!(local.prompt());
                parameters["temperature"] = json!(0);
                parameters["seed"] = json!(42);
                parameters["repeat_penalty"] = json!(1.0);
                parameters["presence_penalty"] = json!(0);
                parameters["max_tokens"] = json!(512);
                parameters["chat_template_kwargs"] = json!({"enable_thinking":false});
            }
            RequestBody {
                parameters,
                output: Output::ResponseFormat {
                    r#type: "json_schema",
                    json_schema: format,
                },
            }
        } else {
            format.metadata["type"] = json!("json_schema");
            RequestBody {
                parameters: json!({"model":MODEL,"reasoning":{"effort":"max"},"service_tier":"fast","instructions":instructions,"input":input}),
                output: Output::Text { format },
            }
        };
        let mut request = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(if key.is_some() { 90 } else { 5 }))
            .build()
            .map_err(transport)?
            .post(url)
            .json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key)
        }
        let mut response = request.send().await.map_err(transport)?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 => Failure::Unauthorized,
                429 => Failure::RateLimited,
                500..=599 => Failure::Server,
                _ => Failure::Http,
            });
        }
        let mut bytes = vec![];
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(Failure::Oversize);
            }
            bytes.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidJson)?;
        let text = if compat {
            let choice = &body["choices"][0];
            if !choice["finish_reason"].is_null() && choice["finish_reason"] != "stop" {
                return Err(Failure::Truncated);
            }
            &choice["message"]["content"]
        } else {
            if body["status"] != "completed" {
                return Err(Failure::Truncated);
            }
            let message = body["output"]
                .as_array()
                .and_then(|items| items.iter().find(|v| v["type"] == "message"))
                .ok_or(Failure::InvalidJson)?;
            let part = &message["content"][0];
            if part["type"] != "output_text" {
                return Err(Failure::InvalidJson);
            }
            &part["text"]
        };
        text.as_str().map(String::from).ok_or(Failure::InvalidJson)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_approval() {
        assert_eq!(
            approved("key", Some("a"), "b"),
            Err(Failure::UnapprovedInput)
        );
        assert_eq!(approved("key", Some("a"), "a"), Ok(()));
        for digest in ["a", "b"] {
            assert_eq!(approved("key", None, digest), Ok(()));
        }
        for key in ["", "  "] {
            assert_eq!(approved(key, None, "a"), Err(Failure::Unauthorized));
        }
    }
}
