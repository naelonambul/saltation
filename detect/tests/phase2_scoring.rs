use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use saltation_detect::{
    api,
    decisions::{DecisionInput, DecisionScorer, Policy, Route::*, minimum, promote},
    evidence::{Correlation, Detector, Event, Kind, aggregate},
    mock,
    store::{AlertStore, InMemoryAlertStore},
};
use saltation_ids::correlation::Reason;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tower::ServiceExt;

fn evidence() -> saltation_detect::evidence::EvidenceBundle {
    let detector = Detector::load("../bank/crates/saltation-ids/tests/fixtures/minimal").unwrap();
    let events = [Event {
        sensor: "secret".into(),
        source_host: "192.0.2.1".into(),
        observed_ms: 1,
        kind: Kind::Alert { sid: Some(42) },
    }];
    detector
        .score(&aggregate(&events).unwrap()[0], 60000, &[], &[])
        .unwrap()
}

async fn server(case: &str) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = mock::router(case);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

fn schema() -> jsonschema::Validator {
    let schema: Value = serde_json::from_str(include_str!(
        "../../contracts/schemas/decision-score-bundle.schema.json"
    ))
    .unwrap();
    jsonschema::validator_for(&schema).unwrap()
}

#[test]
fn projection_and_minimums() {
    let mut e = evidence();
    assert_eq!(minimum(&e), Review);
    let input = json!(DecisionInput::from(&e));
    assert_eq!(input["aggregates"]["mean_duration_missing"], 1.);
    assert_eq!(input["aggregates"]["alert_count_1m"], 1.);
    for forbidden in [
        "secret",
        "192.0.2.1",
        "label",
        "model",
        "evidence_id",
        "sensor",
        "source_host",
    ] {
        assert!(!input.to_string().contains(forbidden));
    }
    e.label = 1 - e.label;
    e.sensor = "untrusted text".into();
    assert_eq!(input, json!(DecisionInput::from(&e)));
    for (advisory, floor) in [
        ("block", UrgentReview),
        ("step_up", Review),
        ("allow", Observe),
    ] {
        e.correlation = Correlation::Correlated {
            advisory,
            decision_ms: 60000,
            policy_version: 1,
            failed_login_ratio: Some(0.9),
            transaction_score: None,
            reasons: vec![Reason::FailedLoginRatio],
        };
        assert_eq!(minimum(&e), floor);
        let projected = json!(DecisionInput::from(&e));
        assert_eq!(projected["reasons"], json!(["failed_login_ratio"]));
        assert_eq!(projected["advisory"], advisory);
    }
}

#[test]
fn thresholds() {
    for (s, p, route) in [
        (1.999, 0.699, Observe),
        (2., 0., Review),
        (0., 0.70, Review),
        (3.499, 0.90, Review),
        (3.5, 0.899, Review),
        (3.5, 0.90, UrgentReview),
    ] {
        for floor in [Observe, Review, UrgentReview] {
            assert_eq!(promote(floor, s, p), floor.max(route));
        }
    }
}

#[tokio::test]
async fn equivalent_native_scores() {
    let e = evidence();
    let validator = schema();
    for case in ["success", "shuffled", "tie"] {
        let addr = server(case).await;
        let mut previous = None;
        for scorer in [DecisionScorer::Qwen(addr), DecisionScorer::OpenAI(addr)] {
            let bundle = scorer.score(&e, &Policy::default()).await;
            let mut value = json!(bundle);
            validator.validate(&value).unwrap();
            assert_eq!(bundle.status, "complete", "{case} {value}");
            assert_eq!(bundle.review_probability, Some(0.9));
            assert_eq!(bundle.severity, Some(3.5));
            assert_eq!(bundle.scenario.as_deref(), Some("A"));
            assert_eq!(
                bundle.scenario_confidence,
                Some(if case == "tie" { 0.5 } else { 0.8 })
            );
            assert_eq!(bundle.route, Review);
            assert_eq!(bundle.shadow_route, Some(UrgentReview));
            for key in ["provider", "model", "api_version", "attempt_id"] {
                value.as_object_mut().unwrap().remove(key);
            }
            if let Some(first) = previous {
                assert_eq!(first, value);
            }
            previous = Some(value);
        }
    }
    let mut value = json!(
        DecisionScorer::Mock
            .score(
                &e,
                &Policy {
                    shadow_promotions: false
                }
            )
            .await
    );
    validator.validate(&value).unwrap();
    assert_eq!(value["provider"], "mock");
    assert_eq!(value["route"], "urgent_review");
    assert!(value["shadow_route"].is_null());
    value["extra"] = json!(true);
    assert!(!validator.is_valid(&value));
}

async fn get(app: &Router, id: &str, status: u16) -> Value {
    let request = Request::get(format!("/v1/alerts/{id}/decision"))
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    if status == 404 {
        return Value::Null;
    }
    serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
}

#[tokio::test]
async fn read_and_replay() {
    let mut store = InMemoryAlertStore::default();
    let mut e = evidence();
    let id = e.alert_id.clone();
    store.upsert(e.clone());
    let store = Arc::new(store);
    let app = api::shared_router(store.clone());
    get(&app, "unknown", 404).await;
    assert_eq!(get(&app, &id, 202).await, json!({"status":"pending"}));
    let alert = store.get(&id).unwrap();
    let result = alert.score(&DecisionScorer::Mock, &Policy::default()).await;
    assert_eq!(get(&app, &id, 200).await, json!(result));
    drop(app);
    let mut store = Arc::into_inner(store).unwrap();
    e.attack_probability = 0.123;
    let replay = store.upsert(e);
    assert_eq!(
        replay.evidence.attack_probability,
        evidence().attack_probability
    );
    assert_eq!(replay.decision().unwrap().status, "complete");
}

#[tokio::test]
async fn failures_preserve_alert() {
    let validator = schema();
    let e = evidence();
    for case in [
        "401",
        "429",
        "500",
        "invalid_sum",
        "refusal",
        "missing_answer",
        "out_of_range",
        "bad_confidence",
        "unknown",
        "duplicate",
        "bad_score",
    ] {
        let addr = server(case).await;
        for scorer in [DecisionScorer::Qwen(addr), DecisionScorer::OpenAI(addr)] {
            let mut store = InMemoryAlertStore::default();
            let alert = store.upsert(e.clone());
            let result = alert.score(&scorer, &Policy::default()).await;
            assert_eq!(result.status, "fallback", "{case}");
            assert_eq!(
                result.reason,
                Some(match case {
                    "401" => "unauthorized",
                    "429" => "rate_limited",
                    "500" => "http_error",
                    _ => "invalid_response",
                })
            );
            assert_eq!(result.route, Review);
            assert_eq!(json!(alert.evidence), json!(e));
            let expected = json!(result);
            validator.validate(&expected).unwrap();
            assert_eq!(get(&api::router(store), &e.alert_id, 200).await, expected);
        }
    }
}

#[tokio::test]
async fn timeout_and_offline_boundary() {
    for (addr, reason) in [
        ("192.0.2.1:80".parse().unwrap(), "destination"),
        (server("timeout").await, "timeout"),
    ] {
        let result = DecisionScorer::OpenAI(addr)
            .score(&evidence(), &Policy::default())
            .await;
        assert_eq!(result.reason, Some(reason));
        assert_eq!(result.route, Review);
    }
}

#[tokio::test]
async fn live_input_must_match_approval() {
    let scorer = DecisionScorer::LiveOpenAI {
        key: String::new(),
        approved_synthetic_digest: "different".into(),
    };
    let result = scorer.score(&evidence(), &Policy::default()).await;
    assert_eq!(result.reason, Some("unapproved_input"));
}

#[tokio::test]
async fn mock_rejects_incomplete_questions() {
    let addr = server("success").await;
    for endpoint in ["decisions", "systemone"] {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{addr}/v1/{endpoint}"))
            .json(&json!({"questions":[]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }
}

#[tokio::test]
async fn calibrated_choice() {
    for case in ["calibrated", "bad_confidence", "non_argmax"] {
        let result = DecisionScorer::OpenAI(server(case).await)
            .score(&evidence(), &Policy::default())
            .await;
        if case == "calibrated" {
            assert_eq!(result.status, "complete");
            assert_eq!(result.scenario_confidence, Some(0.70));
            assert_eq!(json!(result)["scenario_probabilities"]["A"], 0.73);
        } else {
            assert_eq!(result.reason, Some("invalid_response"));
        }
    }
}
