use crate::decisions::{DecisionInput, LEVELS, MODEL, OPTIONS, QWEN, request};
use axum::{Json, Router, http::StatusCode, routing::post};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn router(case: &str) -> Router {
    let mut router = Router::new();
    for (path, qwen) in [("/v1/systemone", true), ("/v1/decisions", false)] {
        let case = case.to_owned();
        router = router.route(
            path,
            post(move |Json(body): Json<Value>| async move {
                let input = body[if qwen { "state" } else { "input" }]
                    .as_str()
                    .ok_or(StatusCode::BAD_REQUEST)?;
                if !serde_json::from_str::<DecisionInput>(input).is_ok_and(|i| i.valid())
                    || body != request(qwen, input)
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                match case.as_str() {
                    "401" => Err(StatusCode::UNAUTHORIZED),
                    "429" => Err(StatusCode::TOO_MANY_REQUESTS),
                    "500" => Err(StatusCode::INTERNAL_SERVER_ERROR),
                    "timeout" => std::future::pending().await,
                    "calibrated" | "non_argmax" | "success" | "shuffled" | "tie"
                    | "invalid_sum" | "refusal" | "missing_answer" | "out_of_range"
                    | "bad_confidence" | "duplicate" | "unknown" | "bad_score" => {
                        Ok(Json(fixture(qwen, &case)))
                    }
                    _ => Err(StatusCode::BAD_REQUEST),
                }
            }),
        );
    }
    for (path, chat) in [("/v1/responses", false), ("/v1/chat/completions", true)] {
        let case = case.to_owned();
        router = router.route(
            path,
            post(move |Json(body): Json<Value>| async move { layout(chat, &case, body).await }),
        );
    }
    router
}

pub(crate) fn fixture(qwen: bool, case: &str) -> Value {
    let p = if case == "calibrated" {
        0.73
    } else if case == "tie" {
        0.5
    } else {
        0.8
    };
    let confidence = if case == "bad_confidence" {
        1.1
    } else if case == "calibrated" {
        0.70
    } else if qwen {
        (9. * p - 1.) / 8.
    } else {
        p
    };
    let choices = OPTIONS
        .into_iter()
        .zip([p, 1. - p, 0., 0., 0., 0., 0., 0., 0.]);
    let levels = [
        0.,
        0.,
        0.,
        0.5,
        if case == "invalid_sum" { 0.4 } else { 0.5 },
    ];
    let score = match case {
        "out_of_range" => 5.,
        "bad_score" => 3.,
        _ => 3.5,
    };
    let mut usage = json!({"input_tokens":100,"output_tokens":0});
    let answers = if qwen {
        let mut answers = json!({
        "review":{"type":"noul","noul":0.9},
        "scenario":{"type":"choice","choice":"A","confidence":confidence,"probabilities":choices.collect::<BTreeMap<_,_>>()},
        "severity":{"type":"score","score":score,"confidence":0.7,"probabilities":levels.into_iter().enumerate().collect::<BTreeMap<_,_>>(),"legend":LEVELS.into_iter().enumerate().collect::<BTreeMap<_,_>>()}
        });
        match case {
            "missing_answer" => {
                answers.as_object_mut().unwrap().remove("review");
            }
            "refusal" => answers["review"] = json!({"type":"refusal"}),
            "duplicate" => answers["scenario"] = answers["review"].clone(),
            "unknown" => answers["review"]["extra"] = json!(true),
            _ => {}
        }
        answers
    } else {
        usage["total_tokens"] = json!(100);
        usage["input_tokens_details"] = json!({"cached_tokens":0,"cache_write_tokens":0});
        usage["output_tokens_details"] = json!({"reasoning_tokens":0});
        let mut answers = vec![
            json!({"type":"predicate","name":"review","probability":0.9}),
            json!({"type":"choice","name":"scenario","choice":"A","confidence":confidence,"probabilities":choices.map(|(value,probability)|json!({"value":value,"probability":probability})).collect::<Vec<_>>()}),
            json!({"type":"score","name":"severity","score":score,"confidence":0.7,"probabilities":levels.into_iter().enumerate().map(|(i,p)|json!({"value":i,"label":i.to_string(),"probability":p})).collect::<Vec<_>>()}),
        ];
        match case {
            "missing_answer" => {
                answers.pop();
            }
            "refusal" => answers[0] = json!({"name":"review","type":"refusal"}),
            "non_argmax" => answers[1]["choice"] = json!("B"),
            "shuffled" => {
                answers[2]["probabilities"]
                    .as_array_mut()
                    .unwrap()
                    .reverse();
                answers.reverse();
            }
            "duplicate" => answers[0] = answers[1].clone(),
            "unknown" => answers[0]["extra"] = json!(true),
            _ => {}
        }
        json!(answers)
    };
    json!({"model":if qwen{QWEN}else{MODEL},"answers":answers,"usage":usage})
}

async fn layout(chat: bool, case: &str, body: Value) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut draft = crate::surfaces::template();
    let nodes = &mut draft["components"];
    match case {
        "401" => return StatusCode::UNAUTHORIZED.into_response(),
        "429" => return StatusCode::TOO_MANY_REQUESTS.into_response(),
        "500" => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        "timeout" => return std::future::pending().await,
        "malformed" => return "{".into_response(),
        "oversize" => return " ".repeat(65537).into_response(),
        "explanation" => draft["explanation"] = json!("snort_alert"),
        "cycle" => nodes[0]["children"][0] = json!("root"),
        "unreachable" => nodes[0]["children"] = json!(["status"]),
        "duplicate_id" => nodes[1]["id"] = json!("risk"),
        "action" => nodes[1]["action"] = json!("run"),
        "path" => nodes[2]["value"]["@path"] = json!("/secret"),
        "fabricated" => nodes[2]["value"] = json!(99),
        "html" | "url" => {
            nodes[3] = json!({"id":"facts","component":"Text","text":if case=="html"{"<script>"}else{"https://example.org"}})
        }
        "large" => {
            for i in 4..33 {
                let id = format!("item{i}");
                nodes[0]["children"].as_array_mut().unwrap().push(json!(id));
                nodes
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id":id,"component":"Text","text":"Evidence"}));
            }
        }
        "deep" => {
            let count = 7;
            let mut list = vec![nodes[1].clone()];
            for i in 1..count {
                list.push(json!({"id":if i==1{"root".into()}else{i.to_string()},"component":"Card","child":if i==count-1{"status".into()}else{(i+1).to_string()}}));
            }
            *nodes = json!(list);
        }
        _ => {}
    }
    let truncated = case == "truncated";
    let text = draft.to_string();
    Json(if chat{
        json!({"model":body["model"],"choices":[{"finish_reason":if truncated{"length"}else{"stop"},"message":{"content":text}}]})
    }else{
        json!({"status":if truncated{"incomplete"}else{"completed"},"output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
    }).into_response()
}

use crate::supervisor::{Profile, RuntimeBackend};

#[derive(Default)]
pub struct SimulatedRuntime(std::sync::Mutex<Option<Profile>>);

impl RuntimeBackend for SimulatedRuntime {
    async fn stop_and_verify(&self) -> Result<(), &'static str> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
    async fn load_and_probe(&self, profile: Profile) -> Result<(), &'static str> {
        let mut active = self.0.lock().unwrap();
        if active.is_some() || profile == Profile::Idle {
            return Err("invalid simulated load");
        }
        *active = Some(profile);
        Ok(())
    }
    async fn dispatch(&self, profile: Profile, input: Value) -> Result<Value, &'static str> {
        (self.0.lock().unwrap().as_ref() == Some(&profile))
            .then_some(input)
            .ok_or("inactive profile")
    }
}
