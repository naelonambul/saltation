use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use saltation_detect::{
    api,
    evidence::*,
    store::{AlertStore, InMemoryAlertStore},
};
use saltation_ids::correlation::{BankEvent, Direction, Signal, TransactionScore, TrustedMapping};
use serde_json::{Value, json};
use tower::ServiceExt;

fn detector() -> Detector {
    Detector::load("../bank/crates/saltation-ids/tests/fixtures/minimal").unwrap()
}

fn event(observed_ms: i64, kind: Kind) -> Event {
    Event {
        sensor: "s".into(),
        source_host: "h".into(),
        observed_ms,
        kind,
    }
}

fn alerts() -> Vec<Event> {
    [Some(1), None, Some(1), Some(2)]
        .into_iter()
        .map(|sid| event(59_999, Kind::Alert { sid }))
        .collect()
}

#[test]
fn observed_minutes_and_nullable_features() {
    let mut events = alerts();
    for (state, duration, port) in [
        ("S0", Some(2.), 80),
        ("SF", None, 80),
        ("REJ", Some(4.), 443),
        ("RSTO", None, 443),
    ] {
        events.push(event(
            60_000,
            Kind::Connection {
                resp_h: "dst".into(),
                resp_p: port,
                orig_bytes: 3,
                resp_bytes: 2,
                duration,
                conn_state: state.into(),
            },
        ));
    }
    events.push(Event {
        sensor: "z".into(),
        ..event(0, Kind::Alert { sid: None })
    });
    events.push(Event {
        source_host: "x".into(),
        ..event(0, Kind::Alert { sid: None })
    });
    let windows = aggregate(&events).unwrap();
    assert_eq!(windows.len(), 4);
    let first = &windows[0];
    assert_eq!(first.key.start_ms, 0);
    assert_eq!(
        (first.input.mean_duration, first.input.max_duration),
        (None, None)
    );
    assert_eq!(
        first.input.features().unwrap(),
        [0., 0., 0., 0., 0., 0., 0., 0., 4., 2., 1., 1.]
    );
    assert_eq!(windows[1].key.start_ms, 60_000);
    assert_eq!(
        windows[1].input.features().unwrap(),
        [4., 1., 2., 12., 8., 3., 4., 0.75, 0., 0., 0., 0.]
    );
    let model = detector();
    assert!(model.score(first, 59_999, &[], &[]).is_err());
    let mut invalid = SecurityWindow {
        key: first.key,
        input: first.input.clone(),
    };
    invalid.key.start_ms = 1;
    assert!(model.score(&invalid, 120_000, &[], &[]).is_err());
    let evidence = model.score(first, 60_000, &[], &[]).unwrap();
    assert_eq!(evidence.label, 0);
    assert!((evidence.attack_probability - 0.22).abs() < 1e-6);
    assert_ne!(
        evidence.alert_id,
        model
            .score(&windows[1], 120_000, &[], &[])
            .unwrap()
            .alert_id
    );
}

#[test]
fn only_matched_bank_evidence_adds_an_advisory() {
    let model = detector();
    let events = alerts();
    let window = &aggregate(&events).unwrap()[0];
    let mapping = TrustedMapping {
        request_id: "r",
        subject: "user",
        sensor: "s",
        source_host: "h",
        available_ms: 1,
    };
    let bank = BankEvent {
        request_id: "r",
        event_ms: 10,
        available_ms: 20,
        signal: Signal::Transaction(TransactionScore {
            value: 0.9,
            minimum: 0.,
            maximum: 1.,
            threshold: 0.8,
            direction: Direction::Higher,
        }),
    };
    let schema: Value = serde_json::from_str(include_str!(
        "../../contracts/schemas/evidence-bundle.schema.json"
    ))
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (mappings, bank_events) in [
        (&[][..], &[bank][..]),
        (&[mapping], &[]),
        (
            &[TrustedMapping {
                sensor: "other",
                ..mapping
            }],
            &[bank],
        ),
    ] {
        let standalone = json!(model.score(window, 60_000, mappings, bank_events).unwrap());
        assert_eq!(standalone["correlation"], json!({"status":"standalone"}));
        validator.validate(&standalone).unwrap();
    }
    let mut value = json!(model.score(window, 60_000, &[mapping], &[bank]).unwrap());
    assert_eq!(value["correlation"]["status"], "correlated");
    assert_eq!(value["correlation"]["advisory"], "block");
    validator.validate(&value).unwrap();
    value["extra"] = json!(true);
    assert!(!validator.is_valid(&value));
}

fn replay() -> EvidenceBundle {
    detector()
        .score(&aggregate(&alerts()).unwrap()[0], 60_000, &[], &[])
        .unwrap()
}

#[test]
fn replay_preserves_enrichment() {
    let store = InMemoryAlertStore::default();
    let first = store.upsert(replay());
    let id = first.alert_id.clone();
    let evidence_id = first.evidence_id.clone();
    store.enrich(&id, "reviewed".into()).unwrap();
    let duplicate = replay();
    assert_eq!(duplicate.alert_id, id);
    assert_eq!(duplicate.evidence_id, evidence_id);
    assert_eq!(
        store
            .upsert(duplicate)
            .enrichment
            .read()
            .unwrap()
            .as_deref(),
        Some("reviewed")
    );
    assert_eq!(store.alerts(200).len(), 1);
}

async fn get(app: &Router, path: &str, status: StatusCode) -> Vec<u8> {
    let response = app
        .clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), status, "{path}");
    to_bytes(response.into_body(), 65536)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn read_routes() {
    let store = InMemoryAlertStore::default();
    let evidence = replay();
    let path = format!("/v1/alerts/{}", evidence.alert_id);
    store.upsert(evidence.clone());
    let app = api::router(store);
    let alert: Value = serde_json::from_slice(&get(&app, &path, StatusCode::OK).await).unwrap();
    assert_eq!(
        alert,
        json!({"alert_id":evidence.alert_id,"evidence_id":evidence.evidence_id,"enrichment":null})
    );
    assert_eq!(
        get(&app, &format!("{path}/evidence"), StatusCode::OK).await,
        serde_json::to_vec(&evidence).unwrap()
    );
    assert_eq!(
        get(&app, "/healthz", StatusCode::OK).await,
        br#"{"status":"ok"}"#
    );
    get(&app, "/readyz", StatusCode::OK).await;
    for path in ["/v1/alerts/missing", "/v1/alerts/missing/evidence"] {
        get(&app, path, StatusCode::NOT_FOUND).await;
    }
}

async fn post_events(app: &Router, body: String, status: StatusCode) -> Vec<u8> {
    let response = app
        .clone()
        .oneshot(
            Request::post("/v1/events")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    to_bytes(response.into_body(), 65536)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn live_ingestion() {
    use saltation_detect::{
        decisions::{DecisionScorer, Policy},
        gateway::LlmGateway,
    };
    let body =
        json!({"events":[{"sensor":"s","source_host":"h","observed_ms":1,"kind":"alert","sid":1}]})
            .to_string();
    post_events(
        &api::router(InMemoryAlertStore::default()),
        body.clone(),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    let app = api::configured(
        std::sync::Arc::new(InMemoryAlertStore::default()),
        LlmGateway::Mock,
        Some(detector()),
        DecisionScorer::Mock,
        Policy::default(),
    );
    post_events(
        &app,
        json!({"events":[]}).to_string(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    post_events(
        &app,
        format!("{body}{}", " ".repeat(256 * 1024)),
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    let list = || async {
        serde_json::from_slice::<Value>(&get(&app, "/v1/alerts", StatusCode::OK).await).unwrap()
    };
    assert_eq!(list().await, json!({"alerts":[]}));
    let accepted: Value =
        serde_json::from_slice(&post_events(&app, body, StatusCode::ACCEPTED).await).unwrap();
    let id = accepted["alert_ids"][0].as_str().unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let result = list().await;
            if result["alerts"][0]["decision_status"] != "pending" {
                break result;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let item = &result["alerts"][0];
    assert_eq!(item["alert_id"], id);
    assert_eq!(item["decision_status"], "complete");
    assert!(item["route"].is_string());
    assert_eq!(item["surface_state"], "pending");
    let surface: Value = serde_json::from_slice(
        &get(&app, &format!("/v1/alerts/{id}/surface"), StatusCode::OK).await,
    )
    .unwrap();
    let data = &surface[2]["updateDataModel"]["value"];
    assert_eq!(data["decision_status"], "complete");
    assert_eq!(data["attack_probability"], item["attack_probability"]);
    assert!(item["evidence_id"].is_string());
}
