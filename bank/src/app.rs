//! Router composition per listener (spec: Bank listeners).
//! - public: customer and admin routes, reached through the tunnel
//! - generator: everything public plus internal (and later ATM, inbound)
//! - metrics: `/metrics` only

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::Response;
use axum::routing::get;
use metrics_exporter_prometheus::PrometheusHandle;
use serde_json::json;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::features;
use crate::shared::clock::Clock;
use crate::shared::context::{self, Listener};
use crate::shared::db::{Db, SqlStmt};
use crate::shared::telemetry;

const READY_PING: SqlStmt = SqlStmt {
    name: "app.readyz",
    sql: "SELECT 1 FROM DUAL",
};

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub clock: Clock,
    pub limits: crate::shared::limits::Limits,
    pub core_client: Option<crate::core_rpc::CoreClient>,
    pub core_rpc_token: Option<String>,
    /// Daily KST midnight settlement maintenance window length in minutes (spec F-27a; 0 disables).
    pub maintenance_minutes: u32,
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, axum::Json<serde_json::Value>) {
    match state.db.run(|s| s.query_row::<i64>(&READY_PING, &[])).await {
        Ok(1) => match &state.core_client {
            Some(client) if client.healthz().await.is_err() => (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"status":"not_ready","oracle":"ok","core":"unavailable"})),
            ),
            Some(_) => (
                StatusCode::OK,
                axum::Json(json!({"status":"ready","oracle":"ok","core":"ok"})),
            ),
            None => (
                StatusCode::OK,
                axum::Json(json!({"status":"ok","oracle":"ok"})),
            ),
        },
        Ok(_) | Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({ "status": "not_ready", "oracle": "unavailable" })),
        ),
    }
}

fn public_routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(readyz))
        .merge(features::auth::router())
        .merge(features::admin::router())
        .merge(features::password_reset::router())
        .merge(features::accounts::router())
        .merge(features::deposits::router())
        .merge(features::loans::router())
        .merge(features::transfers::router())
        .merge(features::payees::router())
}

fn with_layers(router: Router<AppState>, listener: Listener, state: AppState) -> Router {
    router
        .fallback(
            |ctx: context::RequestContext, uri: axum::http::Uri| async move {
                fallback_error(ctx, uri, axum::http::StatusCode::NOT_FOUND, "A0003")
            },
        )
        .method_not_allowed_fallback(
            |ctx: context::RequestContext, uri: axum::http::Uri| async move {
                fallback_error(
                    ctx,
                    uri,
                    axum::http::StatusCode::METHOD_NOT_ALLOWED,
                    "A0002",
                )
            },
        )
        .layer(from_fn_with_state(state.clone(), operation_routes))
        .layer(from_fn(move |req, next| {
            telemetry::request_log(listener, req, next)
        }))
        .layer(from_fn(move |req, next| {
            context::attach(listener, req, next)
        }))
        .with_state(state)
}

fn fallback_error(
    ctx: context::RequestContext,
    uri: axum::http::Uri,
    status: axum::http::StatusCode,
    code: &'static str,
) -> Response {
    use axum::response::IntoResponse;
    if matches!(uri.path(), "/healthz" | "/readyz" | "/metrics")
        || uri.path().starts_with("/internal/")
    {
        return status.into_response();
    }
    crate::shared::api::ApiError::new(
        &ctx,
        status,
        code,
        if code == "A0003" {
            "대상 없음"
        } else {
            "요청 항목 오류"
        },
    )
    .into_response()
}

/// CORS for the public listener (spec: Runtime topology): only the SPA
/// origins listed in `SALTATION_CORS_ORIGINS` (comma-separated).
fn cors() -> CorsLayer {
    let origins: Vec<HeaderValue> = std::env::var("SALTATION_CORS_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|o| !o.is_empty())
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([
            HeaderName::from_static("authorization"),
            HeaderName::from_static("content-type"),
            HeaderName::from_static("x-request-id"),
        ])
        .expose_headers([HeaderName::from_static("x-request-id")])
}

pub fn public_router(state: AppState) -> Router {
    with_layers(public_routes(), Listener::Public, state).layer(cors())
}

pub fn generator_router(state: AppState) -> Router {
    with_layers(
        public_routes()
            .merge(features::internal::router())
            .merge(features::deposits::identity_router())
            .merge(features::admin::seed_router())
            .merge(features::cards::seed_router(features::cards::random_number))
            .merge(features::cards::payment_router())
            .merge(features::password_reset::sms_router())
            .merge(features::inbound::router())
            .merge(features::atm::router()),
        Listener::Generator,
        state,
    )
}

pub fn metrics_router(handle: PrometheusHandle) -> Router {
    Router::new().route(
        "/metrics",
        get(move || {
            telemetry::sample_process_memory();
            std::future::ready(handle.render())
        }),
    )
}

async fn operation_routes(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let bypass = matches!(
        (req.method().as_str(), req.uri().path()),
        (_, "/healthz" | "/readyz")
            | ("GET", "/internal/v1/clock" | "/internal/v1/outbox")
            | (
                "POST",
                "/internal/v1/clock/set"
                    | "/internal/v1/clock/advance"
                    | "/internal/v1/clock/live"
                    | "/internal/v1/mode/live"
            )
    );
    if bypass {
        next.run(req).await
    } else {
        context::operation(State(state), req, next).await
    }
}
