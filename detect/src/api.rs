use crate::{gateway::LlmGateway, store::AlertStore, surfaces};
use axum::{Extension, routing::post};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use std::sync::Arc;

pub fn router(store: impl AlertStore + Send + Sync + 'static) -> Router {
    shared_router(Arc::new(store))
}

pub fn shared_router(store: Store) -> Router {
    with_gateway(store, LlmGateway::Mock)
}

pub fn with_gateway(store: Store, gateway: LlmGateway) -> Router {
    Router::new()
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
    Ok(Json(alert).into_response())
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
    let state = match alert.surface.try_read() {
        Ok(cache) => {
            if let Some(s) = cache.as_ref()
                && s.envelope[2]["updateDataModel"]["value"]["decision_status"]
                    == data["decision_status"]
            {
                return Ok(([(header, s.state)], Json(&s.envelope)).into_response());
            }
            "pending"
        }
        Err(_) => "running",
    };
    Ok(([(header, state)], Json(surfaces::fallback(&id, data))).into_response())
}
