pub(crate) mod core;

use self::core::{Attempt, Plan};
use crate::app::AppState;
use crate::shared::api::{self, ApiError, codes, fields};
use crate::shared::auth::{self, AuthClient};
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::db::{DbError, SqlStmt};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;
use axum::extract::{
    Form, State,
    rejection::{FormRejection, JsonRejection},
};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const SELECT_CLIENT: SqlStmt = sql_stmt!("inbound.select_client", "sql/select_client.sql");
const INSERT_TOKEN: SqlStmt = sql_stmt!("inbound.insert_token", "sql/insert_token.sql");
const ENDPOINT: &str = "/v2.0/transfer/deposit/fin_num";
const FORBIDDEN: &str = "O0003";
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/oauth/2.0/token", post(token))
        .route(ENDPOINT, post(deposit))
}
fn invalid(ctx: &RequestContext) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        "요청 항목 오류",
    )
}
fn forbidden(ctx: &RequestContext) -> ApiError {
    ApiError::new(ctx, StatusCode::FORBIDDEN, FORBIDDEN, "권한이 없습니다")
}
fn db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    outcome::map_db_error(ctx, "inbound", e)
}
#[derive(Deserialize)]
struct TokenRequest {
    client_id: String,
    client_secret: String,
    scope: String,
    grant_type: String,
}
async fn token(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    body: Result<Form<TokenRequest>, FormRejection>,
) -> Result<Response, ApiError> {
    let Form(req) = body.map_err(|_| invalid(&ctx))?;
    if req.grant_type != "client_credentials" {
        return Err(invalid(&ctx));
    }
    let client_id = req.client_id.clone();
    let found: Option<(i64, String, String)> = state
        .db
        .run_in(&stats, move |s| s.query_opt(&SELECT_CLIENT, &[&client_id]))
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    let hash = found
        .as_ref()
        .map(|r| r.1.as_str())
        .unwrap_or_else(|| auth::dummy_hash())
        .to_owned();
    let verified = auth::verify_secret(hash, req.client_secret)
        .await
        .map_err(|_| ApiError::internal(&ctx))?;
    let Some((id, _, scope)) = found.filter(|_| verified) else {
        return Err(ApiError::new(
            &ctx,
            StatusCode::UNAUTHORIZED,
            codes::UNAUTHORIZED,
            "인증 실패",
        ));
    };
    if req.scope != scope || !matches!(scope.as_str(), "oob" | "card") {
        return Err(forbidden(&ctx));
    }
    let (token, hash) = auth::new_token();
    let expires = now + chrono::Duration::days(90);
    let response_scope = scope.clone();
    let c = ctx.clone();
    state
        .db
        .run_in(&stats, move |s| {
            s.execute(&INSERT_TOKEN, &[&hash, &id, &scope, &expires])?;
            outbox::record(
                s,
                &Event::for_request(&c, "request.completed", now, "EXTERNAL", "completed")
                    .codes(codes::SUCCESS, None)
                    .payload(json!({"http_status": 200})),
            )?;
            s.commit()
        })
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    Ok(api::ok(
        &ctx,
        json!({"access_token": token, "token_type": "Bearer", "expires_in": 7776000,
        "scope": response_scope, "client_use_code": req.client_id}),
    ))
}
#[derive(Clone, Deserialize, Serialize)]
struct DepositItem {
    tran_no: String,
    bank_tran_id: String,
    fintech_use_num: String,
    print_content: String,
    tran_amt: String,
    req_client_name: String,
    transfer_purpose: String,
}
#[derive(Clone, Deserialize, Serialize)]
struct DepositRequest {
    cntr_account_type: String,
    cntr_account_num: String,
    wd_print_content: String,
    name_check_option: String,
    tran_dtime: String,
    req_cnt: String,
    req_list: Vec<DepositItem>,
}
impl DepositRequest {
    fn amount(&self) -> Option<i64> {
        let i = self.req_list.first()?;
        let digits = |s: &str, max: usize| {
            !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
        };
        if self.cntr_account_type != "N"
            || self.name_check_option != "off"
            || self.req_cnt != "1"
            || self.req_list.len() != 1
            || i.tran_no != "1"
            || i.transfer_purpose != "TR"
            || !digits(&self.cntr_account_num, 16)
            || self.wd_print_content.chars().count() > 20
            || self.tran_dtime.len() != 14
            || !digits(&self.tran_dtime, 14)
            || !fields::valid_bank_tran_id(&i.bank_tran_id)
            || i.fintech_use_num.chars().count() != 24
            || i.print_content.chars().count() > 20
            || i.req_client_name.chars().count() > 20
            || !digits(&i.tran_amt, 12)
        {
            return None;
        }
        i.tran_amt
            .parse::<i64>()
            .ok()
            .filter(|a| (1..=999_999_999_999).contains(a))
    }
    fn hash(&self) -> String {
        auth::hex(&Sha256::digest(
            serde_json::to_vec(self).expect("request serialization"),
        ))
    }
}
async fn deposit(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    Extension(identity): Extension<outcome::IdentitySlot>,
    who: AuthClient,
    body: Result<Json<DepositRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    if !who.has_scope("oob") {
        return Err(forbidden(&ctx));
    }
    let Json(req) = body.map_err(|_| invalid(&ctx))?;
    let amount = req.amount().ok_or_else(|| invalid(&ctx))?;
    let plan = Plan {
        hash: req.hash(),
        req,
        amount,
        scope: format!("client:{}", who.counterparty_client_id),
        institution_code: who.institution_code,
        ctx: ctx.clone(),
        now,
    };
    let result = if let Some(client) = &state.core_client {
        client
            .inbound_deposits(&ctx.request_id, &stats, &plan)
            .await
    } else {
        core::execute(&state.db, &stats, plan).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    match result {
        Attempt::InvalidSender => Err(invalid(&ctx)),
        Attempt::Done { success, body } => {
            let (status, code, message) = if success {
                (StatusCode::OK, codes::SUCCESS, "")
            } else {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::BANK_REJECTED,
                    "참가기관 거부",
                )
            };
            Ok(api::respond(&ctx, status, code, message, body))
        }
        Attempt::Conflict => Err(ApiError::new(
            &ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "같은 거래고유번호로 다른 요청이 이미 처리되었습니다",
        )),
        Attempt::Stored(status, code, response) => {
            let stored: Value = response
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            identity
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .customer_no = stored["customer_no"].as_str().map(str::to_owned);
            let mut response = api::respond(
                &ctx,
                if status == "DONE" {
                    StatusCode::OK
                } else if code == codes::INVALID_PARAMETER {
                    StatusCode::BAD_REQUEST
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                },
                codes::known(&code).unwrap_or(codes::SYSTEM_ERROR),
                stored["rsp_message"].as_str().unwrap_or(""),
                stored["body"].clone(),
            );
            outcome::annotate(
                &mut response,
                stored["account_no"].as_str().map(str::to_owned),
                Some("INBOUND".into()),
                Some(true),
            );
            Ok(response)
        }
    }
}
