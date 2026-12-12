use crate::store::AlertStore;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use std::sync::Arc;

pub fn router(store: impl AlertStore + Send + Sync + 'static) -> Router {
    Router::new()
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/readyz", get(|| async { StatusCode::OK }))
        .route("/v1/alerts/{id}", get(alert))
        .route("/v1/alerts/{id}/evidence", get(evidence))
        .with_state(Arc::new(store) as Store)
}

type Store = Arc<dyn AlertStore + Send + Sync>;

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
