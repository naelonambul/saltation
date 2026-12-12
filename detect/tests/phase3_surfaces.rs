use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::Request,
    routing::post,
};
use saltation_detect::{
    api,
    decisions::{DecisionScorer, Policy},
    evidence::{Detector, Event, Kind, aggregate},
    gateway::LlmGateway,
    mock,
    store::{AlertStore, InMemoryAlertStore},
};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tower::ServiceExt;

fn setup(gateway: LlmGateway) -> (Router, String, Arc<InMemoryAlertStore>) {
    let detector = Detector::load("../bank/crates/saltation-ids/tests/fixtures/minimal").unwrap();
    let events = [Event {
        sensor: "secret".into(),
        source_host: "192.0.2.1".into(),
        observed_ms: 1,
        kind: Kind::Alert { sid: Some(42) },
    }];
    let mut store = InMemoryAlertStore::default();
    let id = store
        .upsert(
            detector
                .score(&aggregate(&events).unwrap()[0], 60000, &[], &[])
                .unwrap(),
        )
        .alert_id
        .clone();
    let store = Arc::new(store);
    (api::with_gateway(store.clone(), gateway), id, store)
}

async fn server(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

async fn request(app: &Router, id: &str, generate: bool, status: u16) -> (String, Value) {
    let path = format!("/v1/alerts/{id}/surface");
    let req = if generate {
        Request::post(format!("{path}-requests"))
    } else {
        Request::get(path)
    };
    let response = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    if status == 404 {
        return (String::new(), Value::Null);
    }
    let state = response
        .headers()
        .get("x-saltation-surface-state")
        .map_or("", |v| v.to_str().unwrap())
        .into();
    let value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    (state, value)
}

fn compat(provider: &str, addr: SocketAddr) -> LlmGateway {
    LlmGateway::OpenAICompat {
        provider: provider.into(),
        model: format!("{provider}-model"),
        base_url: format!("http://{addr}/v1"),
        live: None,
    }
}

fn assert_schema_order(raw: &str) {
    let mut remaining = raw.split_once(r#""anyOf":["#).unwrap().1;
    for (kind, field) in [
        ("Column", "children"),
        ("Row", "children"),
        ("Card", "child"),
        ("Text", "text"),
        ("Metric", "value"),
        ("Badge", "value"),
        ("EvidenceList", "value"),
    ] {
        let prefix = format!(
            r#""properties":{{"id":{{"type":"string"}},"component":{{"enum":["{kind}"],"type":"string"}},"{field}":"#
        );
        remaining = remaining
            .split_once(&prefix)
            .unwrap_or_else(|| panic!("missing or misordered {kind} properties"))
            .1;
    }
}

#[tokio::test]
async fn wire_contracts() {
    for provider in ["openai", "llama", "gemini", "claude", "openrouter"] {
        let native = provider == "openai";
        let path = if native {
            "/v1/responses"
        } else {
            "/v1/chat/completions"
        };
        let addr=server(Router::new().route(path,post(move|raw:String|async move{
            assert_schema_order(&raw);
            let body: Value = serde_json::from_str(&raw).unwrap();
            assert!(!body.to_string().contains("secret"));
            let draft=json!({"components":[{"id":"root","component":"Card","child":"title"},{"id":"title","component":"Badge","value":{"@path":"/decision_status"}}]}).to_string();
            Json(if native{
                assert_eq!(body["model"],"gpt-6-luna");
                assert_eq!(body["reasoning"]["effort"],"max");
                assert_eq!(body["service_tier"],"fast");
                assert_eq!(body["text"]["format"]["type"],"json_schema");
                assert_eq!(body["text"]["format"]["strict"],true);
                json!({"status":"completed","output":[{"type":"reasoning"},{"type":"message","content":[{"type":"output_text","text":draft}]}]})
            }else{
                assert_eq!(body["model"],format!("{provider}-model"));
                assert_eq!(body["response_format"]["type"],"json_schema");
                assert_eq!(body["response_format"]["json_schema"]["schema"]["additionalProperties"],false);
                assert_eq!(body["messages"][1]["role"],"user");
                json!({"choices":[{"message":{"content":draft}}]})
            })
        }))).await;
        let (app, id, _) = setup(if native {
            LlmGateway::OpenAIResponses(addr)
        } else {
            compat(provider, addr)
        });
        let result = request(&app, &id, true, 200).await.1;
        assert_eq!(result["state"], "complete", "{result}");
        assert_eq!(result["provider"], provider);
        let (state, envelope) = request(&app, &id, false, 200).await;
        assert_eq!(state, "complete");
        assert_eq!(
            envelope[1]["updateComponents"]["components"][0]["component"],
            "Card"
        );
    }
}

#[tokio::test]
async fn fallback_and_boundaries() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../contracts/schemas/a2ui-envelope.schema.json"
    ))
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for case in [
        "401",
        "429",
        "500",
        "malformed",
        "truncated",
        "oversize",
        "cycle",
        "unreachable",
        "duplicate_id",
        "deep",
        "large",
        "html",
        "url",
        "action",
        "path",
        "fabricated",
        "explanation",
        "unapproved",
        "destination",
        "timeout",
    ] {
        let addr = server(mock::router(case)).await;
        let gateway = match case {
            "unapproved" => LlmGateway::LiveOpenAIResponses {
                key: "".into(),
                approved_synthetic_digest: "different".into(),
            },
            "destination" => compat("llama", "192.0.2.1:80".parse().unwrap()),
            "cycle" | "malformed" => LlmGateway::OpenAIResponses(addr),
            _ => compat("claude", addr),
        };
        let (app, id, _) = setup(gateway);
        let (state, expected) = request(&app, &id, false, 200).await;
        assert_eq!(state, "pending");
        let result = request(&app, &id, true, 200).await.1;
        assert_eq!(result["state"], "fallback", "{case}");
        assert_eq!(
            result["reason"],
            match case {
                "401" => "unauthorized",
                "429" => "rate_limited",
                "500" => "server",
                "malformed" => "invalid_json",
                "unapproved" => "unapproved_input",
                "destination" | "timeout" | "truncated" | "oversize" => case,
                _ => "invalid_draft",
            },
            "{case}"
        );
        let (state, envelope) = request(&app, &id, false, 200).await;
        assert_eq!(state, "fallback");
        assert_eq!(expected, envelope);
        validator.validate(&envelope).unwrap();
        for (index, name) in ["createSurface", "updateComponents", "updateDataModel"]
            .iter()
            .enumerate()
        {
            assert_eq!(envelope[index][*name]["surfaceId"], id);
        }
    }
}

#[tokio::test]
async fn lifecycle() {
    let (app, id, store) = setup(LlmGateway::Mock);
    for generate in [true, false] {
        request(&app, "absent", generate, 404).await;
    }
    let result = request(&app, &id, true, 200).await.1;
    assert_eq!(result["revision"], 1);
    let pending = request(&app, &id, false, 200).await.1;
    let data = &pending[2]["updateDataModel"]["value"];
    assert_eq!(data["decision_status"], "pending");
    assert!(data.get("severity").is_none());
    store
        .get(&id)
        .unwrap()
        .score(&DecisionScorer::Mock, &Policy::default())
        .await;
    assert_eq!(request(&app, &id, false, 200).await.0, "pending");
    let next = request(&app, &id, true, 200).await.1;
    assert_eq!(next["revision"], 2);
    assert_ne!(next["input_digest"], result["input_digest"]);
    let (state, envelope) = request(&app, &id, false, 200).await;
    assert_eq!(state, "complete");
    let data = &envelope[2]["updateDataModel"]["value"];
    assert_eq!(data["decision_status"], "complete");
    assert_eq!(data["severity"], 3.5);
}

#[tokio::test]
async fn concurrent_requests_share_generation() {
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let wait = release.clone();
    let addr = server(Router::new().route(
        "/v1/responses",
        post(move || async move {
            signal.notify_one();
            wait.notified().await;
            axum::http::StatusCode::TOO_MANY_REQUESTS
        }),
    ))
    .await;
    let (app, id, _) = setup(LlmGateway::OpenAIResponses(addr));
    let client = app.clone();
    let alert = id.clone();
    let job = tokio::spawn(async move { request(&client, &alert, true, 200).await });
    tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    assert_eq!(request(&app, &id, false, 200).await.0, "running");
    assert_eq!(request(&app, &id, true, 202).await.1["state"], "running");
    release.notify_one();
    assert_eq!(job.await.unwrap().1["revision"], 1);
    assert_eq!(request(&app, &id, false, 200).await.0, "fallback");
}
