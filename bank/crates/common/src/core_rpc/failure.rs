use crate::{
    core_rpc::{RpcResponse, routes::CLOSED_DAY_HEADER},
    shared::telemetry::RequestStats,
};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
pub struct RpcFailure(StatusCode, Option<RpcResponse<()>>, bool);
impl RpcFailure {
    pub fn movement_admission(status: StatusCode) -> Self {
        Self(status, None, status == StatusCode::SERVICE_UNAVAILABLE)
    }
    pub fn db(status: StatusCode, stats: &RequestStats) -> Self {
        Self(status, Some(RpcResponse::new((), stats)), false)
    }
}
impl From<StatusCode> for RpcFailure {
    fn from(status: StatusCode) -> Self {
        Self(status, None, false)
    }
}
impl IntoResponse for RpcFailure {
    fn into_response(self) -> Response {
        let mut response = match self.1 {
            Some(stats) => (self.0, Json(stats)).into_response(),
            None => self.0.into_response(),
        };
        if self.2 {
            response
                .headers_mut()
                .insert(CLOSED_DAY_HEADER, axum::http::HeaderValue::from_static("1"));
        }
        response
    }
}
