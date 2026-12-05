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
use crate::shared::clock::ReadClock;
use crate::shared::context::{self, Listener};
use crate::shared::db::{Db, SqlStmt};
use crate::shared::telemetry;

const READY_PING: SqlStmt = SqlStmt {
    name: "app.readyz",
    sql: "SELECT 1 FROM DUAL",
};

use argon2::password_hash::Output;
use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub struct IngressAuth {
    sim: Option<Output>,
    internal: Option<Output>,
    pub trusted_proxy: Option<std::net::IpAddr>,
}

impl IngressAuth {
    pub fn new(sim: Option<&str>, internal: Option<&str>) -> anyhow::Result<Self> {
        let digest = |value: Option<&str>| {
            value
                .filter(|v| !v.trim().is_empty())
                .map(|v| Self::digest(v.as_bytes()))
        };
        let sim = digest(sim);
        let internal = digest(internal);
        anyhow::ensure!(
            sim.is_none() || sim != internal,
            "ingress credentials must differ"
        );
        Ok(Self {
            sim,
            internal,
            trusted_proxy: None,
        })
    }

    fn digest(value: &[u8]) -> Output {
        Output::new(&Sha256::digest(value)).expect("SHA-256 digest length")
    }

    fn verify(
        headers: &mut axum::http::HeaderMap,
        name: &'static str,
        expected: Option<&Output>,
    ) -> bool {
        let all = headers.get_all(name);
        let mut values = all.iter();
        let valid = values
            .next()
            .zip(expected)
            .is_some_and(|(v, digest)| Self::digest(v.as_bytes()).eq(digest))
            && values.next().is_none();
        headers.remove(name);
        valid
    }
}

#[derive(Clone, Copy)]
struct InternalAuthorized;

async fn ingress(State(auth): State<IngressAuth>, mut req: Request, next: Next) -> Response {
    let mut values = req.headers().get_all("x-atm-terminal-token").iter();
    let terminal_hash = values
        .next()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty() && values.next().is_none())
        .map(crate::shared::auth::token_hash);
    req.headers_mut().remove("x-atm-terminal-token");
    if let Some(hash) = terminal_hash {
        req.extensions_mut()
            .insert(features::atm::TerminalToken(hash));
    }
    let sim = IngressAuth::verify(req.headers_mut(), "x-sim-token", auth.sim.as_ref());
    let internal = IngressAuth::verify(
        req.headers_mut(),
        "x-internal-token",
        auth.internal.as_ref(),
    );
    if internal {
        req.extensions_mut().insert(InternalAuthorized);
    }
    let listener = if sim {
        Listener::Generator
    } else {
        Listener::Public
    };
    if let Some(proxy) = auth.trusted_proxy
        && req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .is_some_and(|peer| peer.0.ip() == proxy)
    {
        req.extensions_mut().insert(context::TrustedProxy);
    }
    context::attach(listener, req, next).await
}

async fn internal_guard(req: Request, next: Next) -> Response {
    use axum::response::IntoResponse;
    if req.uri().path().starts_with("/internal/v1/")
        && req.extensions().get::<InternalAuthorized>().is_none()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(req).await
}

#[derive(Clone)]
pub struct ServiceState {
    pub ingress: IngressAuth,
    pub db: Db,
    pub clock: ReadClock,
    pub limits: crate::shared::limits::Limits,
    pub core: std::sync::Arc<dyn bank_common::core_rpc::CoreOps>,
    pub maintenance_minutes: u32,
}

pub type AppState = ServiceState;
fn has_product_signing_key() -> bool {
    std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
        .ok()
        .is_some_and(|value| !value.trim().is_empty())
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, axum::Json<serde_json::Value>) {
    match state.db.run(|s| s.query_row::<i64>(&READY_PING, &[])).await {
        Ok(1) => match state.core.healthz().await {
            Err(_) => (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"status":"not_ready","oracle":"ok","core":"unavailable"})),
            ),
            Ok(bank_common::core_rpc::CoreHealth::Remote) if has_product_signing_key() => (
                StatusCode::OK,
                axum::Json(json!({"status":"ready","oracle":"ok","core":"ok"})),
            ),
            Ok(bank_common::core_rpc::CoreHealth::Remote) => (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({
                    "status": "not_ready",
                    "oracle": "ok",
                    "core": "ok",
                    "product_signing_key": "missing"
                })),
            ),
            Ok(bank_common::core_rpc::CoreHealth::Local) => (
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
        .merge(features::mydata::router())
        .merge(features::installment::router())
        .merge(features::insurance::router())
        .merge(features::savings::router())
        .merge(features::investment::router())
        .merge(features::pension::router())
        .merge(features::transfers::router())
        .merge(features::payees::router())
}

fn with_layers(router: Router<AppState>, state: AppState) -> Router {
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
        .layer(cors())
        .layer(from_fn(internal_guard))
        .layer(from_fn(telemetry::request_log))
        .layer(from_fn_with_state(state.ingress.clone(), ingress))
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

pub fn service_router(state: AppState) -> Router {
    let registry = std::sync::Arc::new(vec![
        features::installment::pending_domain(),
        features::savings::pending_domain(),
        features::insurance::pending_domain(),
        features::investment::pending_domain(),
        features::pension::pending_domain(),
    ]);
    let sample_state = state.clone();
    let sample_registry = std::sync::Arc::downgrade(&registry);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let Some(sample_registry) = sample_registry.upgrade() else {
                break;
            };
            if let Err(error) =
                crate::shared::pending_operations::inspect(&sample_state, &sample_registry).await
            {
                tracing::warn!(%error, "pending operation metrics refresh failed");
            }
        }
    });
    let control = features::internal::router()
        .merge(features::deposits::identity_router())
        .merge(features::admin::seed_router())
        .merge(features::cards::seed_router(features::cards::random_number))
        .merge(features::password_reset::sms_router());
    with_layers(
        public_routes()
            .merge(features::cards::payment_router())
            .merge(features::inbound::router())
            .merge(features::atm::router())
            .merge(control)
            .layer(axum::Extension(registry)),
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use tower::ServiceExt;

    #[tokio::test]
    async fn pending_operator_routes_require_internal_authorization() {
        let auth = IngressAuth::new(Some("sim"), Some("internal")).unwrap();
        let router = Router::new()
            .route(
                "/internal/v1/product-operations/pending",
                get(|| async { "ok" }),
            )
            .route(
                "/internal/v1/product-operations/reconcile",
                axum::routing::post(|| async { "ok" }),
            )
            .layer(from_fn(internal_guard))
            .layer(from_fn_with_state(auth, ingress));
        for (method, path) in [(Method::GET, "pending"), (Method::POST, "reconcile")] {
            for token in [None, Some("wrong"), Some("internal")] {
                let mut request = Request::builder()
                    .method(method.clone())
                    .uri(format!("/internal/v1/product-operations/{path}"))
                    .header("x-sim-token", "sim");
                if let Some(token) = token {
                    request = request.header("x-internal-token", token);
                }
                let response = router
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    if token == Some("internal") {
                        StatusCode::OK
                    } else {
                        StatusCode::FORBIDDEN
                    }
                );
            }
        }
    }

    #[test]
    fn pending_registry_covers_each_product_once() {
        let entries = [
            features::installment::pending_domain(),
            features::savings::pending_domain(),
            features::insurance::pending_domain(),
            features::investment::pending_domain(),
            features::pension::pending_domain(),
        ];
        let names: std::collections::BTreeSet<_> = entries.iter().map(|entry| entry.name).collect();
        assert_eq!(
            names,
            [
                "installment",
                "savings",
                "insurance",
                "investment",
                "pension"
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(names.len(), entries.len());
    }

    #[tokio::test]
    async fn business_context_resolves_both_credentials_independently() {
        let mut auth = IngressAuth::new(Some("sim"), Some("internal")).unwrap();
        auth.trusted_proxy = Some("127.0.0.2".parse().unwrap());
        let router = Router::new()
            .route(
                "/business",
                get(
                    |ctx: context::RequestContext, headers: axum::http::HeaderMap| async move {
                        assert!(!headers.contains_key("x-sim-token"));
                        assert!(!headers.contains_key("x-internal-token"));
                        assert!(!headers.contains_key("x-atm-terminal-token"));
                        axum::Json(json!([
                            ctx.listener.event_label(),
                            ctx.human,
                            ctx.ip,
                            ctx.region,
                            ctx.device_id
                        ]))
                    },
                ),
            )
            .layer(from_fn_with_state(auth, ingress));
        for peer in ["127.0.0.1", "127.0.0.2"] {
            for sim in [false, true] {
                for internal in [false, true] {
                    let mut req = Request::builder()
                        .uri("/business")
                        .extension(ConnectInfo(
                            format!("{peer}:1234")
                                .parse::<std::net::SocketAddr>()
                                .unwrap(),
                        ))
                        .header("cf-connecting-ip", "192.0.2.2")
                        .header("cf-ipcountry", "KR")
                        .header("x-atm-terminal-token", "terminal")
                        .header("x-sim-ip", "192.0.2.1")
                        .header("x-sim-region", "US")
                        .header("x-sim-device", "phone");
                    if sim {
                        req = req.header("x-sim-token", "sim");
                    }
                    if internal {
                        req = req.header("x-internal-token", "internal");
                    }
                    let res = router
                        .clone()
                        .oneshot(req.body(Body::empty()).unwrap())
                        .await
                        .unwrap();
                    assert_eq!(res.status(), StatusCode::OK);
                    let bytes = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
                    let expected = if sim {
                        json!(["generator", false, "192.0.2.1", "US", "phone"])
                    } else if peer == "127.0.0.2" {
                        json!(["public", true, "192.0.2.2", "KR", null])
                    } else {
                        json!(["public", true, peer, null, null])
                    };
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                        expected
                    );
                }
            }
        }
    }
}
