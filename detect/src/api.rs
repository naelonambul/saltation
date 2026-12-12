use crate::{
    decisions::{DecisionScorer, Policy},
    evidence::{Detector, Event, aggregate},
    gateway::LlmGateway,
    store::{Alert, AlertStore},
    surfaces,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn router(store: impl AlertStore + Send + Sync + 'static) -> Router {
    shared_router(Arc::new(store))
}

pub fn shared_router(store: Store) -> Router {
    with_gateway(store, LlmGateway::Mock)
}

pub fn with_gateway(store: Store, gateway: LlmGateway) -> Router {
    configured(
        store,
        gateway,
        None,
        DecisionScorer::Mock,
        Policy::default(),
    )
}

struct Ingestion {
    detector: Option<Detector>,
    scorer: DecisionScorer,
    policy: Policy,
}

impl Ingestion {
    fn schedule(self: &Arc<Self>, alert: Arc<Alert>) {
        let config = self.clone();
        tokio::spawn(async move {
            alert.score(&config.scorer, &config.policy).await;
        });
    }
}

pub fn configured(
    store: Store,
    gateway: LlmGateway,
    detector: Option<Detector>,
    scorer: DecisionScorer,
    policy: Policy,
) -> Router {
    let ingestion = Arc::new(Ingestion {
        detector,
        scorer,
        policy,
    });
    if ingestion.detector.is_some() {
        for alert in store.alerts(usize::MAX) {
            ingestion.schedule(alert);
        }
    }
    Router::new()
        .route(
            "/v1/events",
            post(ingest).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .layer(Extension(ingestion))
        .route("/v1/alerts", get(list))
        .route("/v1/alerts/{id}/surface", get(surface))
        .route("/v1/alerts/{id}/surface-requests", post(generate))
        .layer(Extension(Arc::new(gateway)))
        .route(
            "/healthz",
            get(|| async { Json(serde_json::json!({"status":"ok"})) }),
        )
        .route("/readyz", get(|| async { StatusCode::OK }))
        .route("/v1/alerts/{id}", get(alert))
        .route("/v1/alerts/{id}/evidence", get(evidence))
        .route("/v1/alerts/{id}/decision", get(decision))
        .with_state(store)
}

pub type Store = Arc<dyn AlertStore + Send + Sync>;

async fn alert(State(store): State<Store>, Path(id): Path<String>) -> Result<Response, StatusCode> {
    let alert = store.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(&*alert).into_response())
}

async fn evidence(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let alert = store.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(&alert.evidence).into_response())
}

async fn decision(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let alert = store.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(match alert.decision() {
        Some(bundle) => Json(bundle).into_response(),
        None => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status":"pending"})),
        )
            .into_response(),
    })
}

async fn generate(
    State(store): State<Store>,
    Path(id): Path<String>,
    Extension(gateway): Extension<Arc<LlmGateway>>,
) -> Result<Response, StatusCode> {
    let alert = store.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let Ok(_generation) = alert.generation.try_lock() else {
        return Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"state":"running"})),
        )
            .into_response());
    };
    let mut cache = alert.surface.write().await;
    let revision = cache.as_ref().map_or(1, |s| s.revision + 1);
    let data = surfaces::model(&alert.evidence, alert.decision());
    let result = surfaces::Surface::generate(&id, data, &gateway, revision).await;
    Ok(Json(cache.insert(result)).into_response())
}

async fn surface(
    State(store): State<Store>,
    Path(id): Path<String>,
) -> Result<Response, StatusCode> {
    let alert = store.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    let data = surfaces::model(&alert.evidence, alert.decision());
    let header = "x-saltation-surface-state";
    let (state, envelope) =
        cached_surface(&alert, &data["decision_status"], |s| s.envelope.clone());
    Ok((
        [(header, state)],
        Json(envelope.unwrap_or_else(|| surfaces::fallback(&id, data))),
    )
        .into_response())
}

fn cached_surface<T>(
    alert: &Alert,
    status: &Value,
    read: impl FnOnce(&surfaces::Surface) -> T,
) -> (&'static str, Option<T>) {
    let Ok(cache) = alert.surface.try_read() else {
        return ("running", None);
    };
    if let Some(s) = cache.as_ref()
        && s.envelope[2]["updateDataModel"]["value"]["decision_status"] == *status
    {
        return (s.state, Some(read(s)));
    }
    ("pending", None)
}

async fn list(State(store): State<Store>) -> Json<Value> {
    let alerts: Vec<_> = store
        .alerts(200)
        .iter()
        .map(|alert| {
            let decision = alert.decision();
            let status = decision.map_or("pending", |d| d.status);
            json!({
                "alert_id":alert.alert_id, "evidence_id":alert.evidence_id,
                "attack_probability":alert.evidence.attack_probability,
                "decision_status":status, "route":decision.map(|d| &d.route),
                "surface_state":cached_surface(alert,&json!(status), |_| ()).0
            })
        })
        .collect();
    Json(json!({"alerts":alerts}))
}

#[derive(serde::Deserialize)]
struct Batch {
    events: Vec<Event>,
    decision_ms: Option<i64>,
}

async fn ingest(
    State(store): State<Store>,
    Extension(config): Extension<Arc<Ingestion>>,
    Json(batch): Json<Batch>,
) -> Result<impl IntoResponse, StatusCode> {
    let detector = config
        .detector
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let invalid = StatusCode::BAD_REQUEST;
    let latest = batch
        .events
        .iter()
        .map(|e| e.observed_ms)
        .max()
        .ok_or(invalid)?;
    let decision_ms = match batch.decision_ms {
        Some(ms) => ms,
        None => latest
            .checked_add(60_000)
            .and_then(|ms| ms.checked_add((-ms).rem_euclid(60_000)))
            .ok_or(invalid)?,
    };
    let evidence = aggregate(&batch.events)
        .map_err(|_| invalid)?
        .iter()
        .map(|window| detector.score(window, decision_ms, &[], &[]))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid)?;
    let mut ids = Vec::new();
    for bundle in evidence {
        let alert = store.upsert(bundle);
        ids.push(alert.alert_id.clone());
        config.schedule(alert);
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"alert_ids":ids}))))
}
