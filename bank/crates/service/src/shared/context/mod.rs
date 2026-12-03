use std::time::Duration;

use crate::app::AppState;
use crate::shared::api::ApiError;
use crate::shared::db::DbError;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
pub use bank_common::shared::context::*;
pub async fn operation(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let ctx = req
        .extensions()
        .get::<RequestContext>()
        .cloned()
        .unwrap_or_else(|| RequestContext::from_headers(Listener::Public, req.headers(), None));
    let recorder = crate::shared::outcome::Recorder::attach(&mut req, ctx.clone());
    let (parts, body) = req.into_parts();
    let read = tokio::time::timeout(Duration::from_secs(10), to_bytes(body, 1_048_576)).await;
    let (bytes, rejection) = match read {
        Ok(Ok(bytes)) => (bytes, None),
        Ok(Err(_)) => (
            Default::default(),
            Some(
                ApiError::new(&ctx, StatusCode::PAYLOAD_TOO_LARGE, "A0002", "invalid body")
                    .into_response(),
            ),
        ),
        Err(_) => (
            Default::default(),
            Some(
                ApiError::new(&ctx, StatusCode::REQUEST_TIMEOUT, "A0002", "body timeout")
                    .into_response(),
            ),
        ),
    };
    req = Request::from_parts(parts, Body::from(bytes));
    let ticket = match state.clock.enter().await {
        Ok(ticket) => ticket,
        Err(error) => {
            recorder.unrecorded();
            return if rejection.is_some() {
                ApiError::busy(&ctx).into_response()
            } else {
                match error {
                    DbError::Busy => ApiError::busy(&ctx).into_response(),
                    _ => {
                        tracing::error!(request_id = %ctx.request_id, %error, "business clock unavailable");
                        ApiError::internal(&ctx).into_response()
                    }
                }
            };
        }
    };
    let now = ticket.now;
    let rejection = rejection.or_else(|| {
        if !recorder.is_customer_channel() {
            return None;
        }
        let retry_after = maintenance_retry_after(now, state.maintenance_minutes)?;
        let mut response = ApiError::new(
            &ctx,
            StatusCode::SERVICE_UNAVAILABLE,
            crate::shared::api::codes::BUSY,
            "일일 정산 점검 중입니다",
        )
        .into_response();
        if let Ok(value) = HeaderValue::from_str(&retry_after.to_string()) {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, value);
        }
        if let Some((kind, _)) = recorder.money_operation() {
            crate::shared::outcome::annotate(&mut response, None, Some(kind.into()), None);
        }
        Some(response)
    });
    req.extensions_mut().insert(BusinessTime(now));
    let task_recorder = recorder.clone();
    let task_state = state.clone();
    // Detach on cancellation: blocking database work must retain the read guard.
    match tokio::spawn(async move {
        let response = match rejection {
            Some(response) => response,
            None => next.run(req).await,
        };
        let response = task_recorder.finish(&task_state, now, response).await;
        drop(ticket);
        response
    })
    .await
    {
        Ok(response) => response,
        Err(_) => {
            recorder
                .finish(&state, now, ApiError::internal(&ctx).into_response())
                .await
        }
    }
}
