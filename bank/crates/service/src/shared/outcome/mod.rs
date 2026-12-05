//! Request completion metadata and the final, fail-closed outbox write.
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, FixedOffset};

use crate::shared::api::ApiError;
use crate::shared::auth::AuthState;
use crate::shared::context::RequestContext;
use crate::shared::outbox::{self, Event};
use crate::shared::telemetry::RequestStats;
pub use bank_common::shared::outcome::*;

#[derive(Clone)]
pub struct Recorder {
    pub ctx: RequestContext,
    stats: RequestStats,
    identity: IdentitySlot,
    arrival: Arrival,
    endpoint: String,
    method: String,
    channel: &'static str,
    excluded: bool,
}
impl Recorder {
    pub fn attach(req: &mut Request, ctx: RequestContext) -> Self {
        let identity = req
            .extensions_mut()
            .get_or_insert_default::<IdentitySlot>()
            .clone();
        let path = req.uri().path();
        let endpoint = req
            .extensions()
            .get::<MatchedPath>()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_else(|| "unmatched".into());
        if let Some(stats) = req.extensions().get::<RequestStats>() {
            let mut stats = stats.lock().unwrap_or_else(|e| e.into_inner());
            stats.outcome_endpoint = Some(endpoint.clone());
            stats.outcome_method = Some(req.method().to_string());
            stats.outcome_arrival = req.extensions().get::<Arrival>().map(|a| a.0);
        }
        let channel = if path.starts_with("/atm/v1/") {
            "ATM"
        } else if path.starts_with("/admin/v1/") {
            "ADMIN"
        } else if path == "/card/v1/authorize"
            && ctx.listener == crate::shared::context::Listener::Generator
        {
            "CARD"
        } else if matches!(path, "/oauth/2.0/token" | "/v2.0/transfer/deposit/fin_num") {
            "EXTERNAL"
        } else {
            "MOBILE"
        };
        Self {
            ctx,
            stats: req
                .extensions()
                .get::<RequestStats>()
                .cloned()
                .unwrap_or_default(),
            identity,
            arrival: req
                .extensions()
                .get::<Arrival>()
                .copied()
                .unwrap_or(Arrival(Instant::now())),
            endpoint,
            method: req.method().to_string(),
            channel,
            excluded: req.method() == axum::http::Method::OPTIONS
                || matches!(path, "/healthz" | "/metrics")
                || path.starts_with("/internal/"),
        }
    }

    pub fn money_operation(&self) -> Option<(&'static str, &'static str)> {
        money_operation(&self.method, &self.endpoint)
    }

    /// True for customer/channel endpoints subject to the daily F-27a maintenance window
    /// (everything except `/admin/*`, `/internal/*`, `/healthz`, `/readyz`, `/metrics`, and `OPTIONS`).
    pub fn is_customer_channel(&self) -> bool {
        !self.excluded && self.channel != "ADMIN"
    }

    pub fn unrecorded(&self) {
        if !self.excluded {
            metrics::counter!("bank_request_outcomes_unrecorded_total", "listener" => self.ctx.listener.as_str()).increment(1);
            tracing::warn!(request_id = %self.ctx.request_id, "request outcome was not recorded");
        }
    }

    pub async fn finish(
        &self,
        state: &impl AuthState,
        now: DateTime<FixedOffset>,
        mut response: Response,
    ) -> Response {
        let (completion_committed, core_completion_unknown) = {
            let guard = self.stats.lock().unwrap_or_else(|e| e.into_inner());
            (guard.completion_committed, guard.core_completion_unknown)
        };
        if self.excluded || completion_committed {
            return response;
        }
        let metadata = response
            .extensions()
            .get::<ResponseMetadata>()
            .cloned()
            .unwrap_or_default();
        let identity = self
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut event = Event::for_request(
            &self.ctx,
            "request.completed",
            now,
            self.channel,
            if response.status().as_u16() < 400 {
                "completed"
            } else {
                "rejected"
            },
        );
        event.rsp_code = metadata.rsp_code;
        event.bank_rsp_code = metadata.bank_rsp_code;
        event.account_no = metadata.account_no.or(identity.account_no);
        let terminal_id = metadata.terminal_id.or(identity.terminal_id);
        event.customer_no = identity.customer_no;
        event.session_id = identity.session_id;
        if event.device_id.is_none() {
            event.device_id = identity.device_id;
        }
        event.payload = serde_json::json!({
            "endpoint": self.endpoint,
            "method": self.method,
            "http_status": response.status().as_u16(),
            "duration_ms": self.arrival.0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        });
        if let Some(kind) = metadata.request_type {
            event.payload["request_type"] = kind.into();
        }
        if let Some(replayed) = metadata.replayed {
            event.payload["replayed"] = replayed.into();
        }
        if core_completion_unknown {
            event.payload["core_completion"] = "unknown".into();
        }
        let operation = if matches!(response.status().as_u16(), 401 | 403) {
            money_operation(&self.method, &self.endpoint)
        } else {
            None
        };
        let ctx = self.ctx.clone();
        if state
            .auth_db()
            .run_in(&self.stats, move |s| {
                if let Some((kind, channel)) = operation {
                    event.channel = channel;
                    event.payload["request_type"] = kind.into();
                    let (id, reused) =
                        reject_attempt(s, &ctx, &event, None, terminal_id.as_deref())?;
                    if reused {
                        event.payload["attempt_id"] = id.into();
                    }
                }
                outbox::record(s, &event)?;
                s.commit()
            })
            .await
            .is_err()
        {
            self.unrecorded();
            if response.status().as_u16() < 500
                || self
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_touch
                    .is_some()
            {
                response = ApiError::busy(&self.ctx).into_response();
            }
        }
        response
    }
}
fn money_operation(method: &str, route: &str) -> Option<(&'static str, &'static str)> {
    if method != "POST" {
        return None;
    }
    match route {
        "/card/v1/authorize" => Some(("CARD_PAYMENT", "CARD")),
        "/atm/v1/cash/withdraw" => Some(("ATM_WITHDRAW", "ATM")),
        "/atm/v1/cash/deposit" => Some(("ATM_DEPOSIT", "ATM")),
        "/v2.0/transfer/withdraw/fin_num" => Some(("TRANSFER", "MOBILE")),
        "/v2.0/transfer/deposit/fin_num" => Some(("INBOUND", "EXTERNAL")),
        "/v2.0/ext/deposits" => Some(("TERM_OPEN", "MOBILE")),
        "/v2.0/ext/deposits/{id}/close" => Some(("TERM_CLOSE", "MOBILE")),
        "/v2.0/ext/loans" => Some(("LOAN_TAKE", "MOBILE")),
        "/v2.0/ext/loans/{id}/repay" => Some(("LOAN_REPAY", "MOBILE")),
        _ => None,
    }
}
