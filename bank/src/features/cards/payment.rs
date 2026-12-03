use axum::{Extension, extract::State, http::StatusCode, response::Response};
use serde_json::{Value, json};

use super::core::{self, Attempt, Decision, Plan, REQUEST_TYPE};
use super::fx;
use crate::app::AppState;
use crate::shared::api::{self, ApiError, codes};
use crate::shared::auth::AuthClient;
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;

fn respond(decision: Decision, ctx: &RequestContext, replayed: bool) -> Response {
    let (bank_code, message) = decision.bank_result();
    let body = json!({
        "approved": decision.decline.is_none(),
        "decline_reason": decision.decline,
        "krw_amount": decision.krw_amount.to_string(),
        "bank_rsp_code": bank_code,
        "bank_rsp_message": message,
    });
    let mut response = api::respond(ctx, decision.status(), decision.code(), message, body);
    outcome::annotate(
        &mut response,
        decision.account_no,
        Some(REQUEST_TYPE.into()),
        Some(replayed),
    );
    response
}

pub(super) async fn authorize(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    client: AuthClient,
    body: Result<api::Json<Value>, ApiError>,
) -> Result<Response, ApiError> {
    if !client.has_scope("card") {
        return Err(ApiError::new(
            &ctx,
            StatusCode::FORBIDDEN,
            "O0003",
            "카드 결제 권한이 없습니다",
        ));
    }
    let api::Json(message) = body?;
    let validated = fx::validate(&message).map_err(|field| {
        ApiError::new(
            &ctx,
            StatusCode::BAD_REQUEST,
            codes::INVALID_PARAMETER,
            format!("요청 항목 오류 ({field})"),
        )
    })?;
    let plan = Plan {
        ctx: ctx.clone(),
        now,
        client_id: client.client_id,
        scope: format!("client:{}", client.counterparty_client_id),
        validated,
    };
    let result = if let Some(client) = &state.core_client {
        client.cards_payments(&ctx.request_id, &stats, &plan).await
    } else {
        core::execute(&state.db, &stats, plan).await
    }
    .map_err(|error| outcome::map_db_error(&ctx, "card payment", &error))?;
    match result {
        Attempt::Executed(result) => Ok(respond(result, &ctx, false)),
        Attempt::Replay(result) => Ok(respond(result, &ctx, true)),
        Attempt::Conflict => Err(ApiError::new(
            &ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "같은 멱등성 키 또는 요청 ID로 다른 요청이 이미 처리되었습니다",
        )),
    }
}
