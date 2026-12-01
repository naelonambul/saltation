//! Recipient inquiry and the authenticated customer's active payees.

pub(crate) mod core;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use self::core::{RecipientRejection, RegisterPayeeOutcome};
use crate::app::AppState;
use crate::shared::api::fields::{BANK_CODE, BANK_NAME};
use crate::shared::api::{self, ApiError, codes, fields};
use crate::shared::auth::AuthCustomer;
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::db::DbError;
use crate::shared::telemetry::RequestStats;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2.0/inquiry/receive", post(inquiry))
        .route("/v2.0/ext/payees", get(list).post(register).delete(delete))
}
fn db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    tracing::error!(request_id = %ctx.request_id, error = %e, "payee database error");
    if matches!(e, DbError::Busy) {
        ApiError::busy(ctx)
    } else {
        ApiError::internal(ctx)
    }
}
fn invalid(ctx: &RequestContext) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        "요청 항목 오류",
    )
}
fn valid_recipient(bank: &str, account: &str) -> bool {
    bank.len() == 3
        && bank.bytes().all(|b| b.is_ascii_digit())
        && !account.is_empty()
        && account.len() <= 16
        && account.bytes().all(|b| b.is_ascii_digit())
}

fn rejection_body(rejection: RecipientRejection) -> Value {
    let (code, message) = match rejection {
        RecipientRejection::InvalidState => ("403", "계좌 상태 오류"),
        RecipientRejection::NotFound => ("404", "계좌 없음"),
    };
    json!({"bank_rsp_code": code, "bank_rsp_message": message})
}
#[derive(Deserialize)]
struct Inquiry {
    bank_tran_id: String,
    bank_code_std: String,
    account_num: String,
    tran_amt: String,
    tran_dtime: String,
}
async fn inquiry(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    _who: AuthCustomer,
    crate::shared::api::Json(req): crate::shared::api::Json<Inquiry>,
) -> Result<Response, ApiError> {
    if !valid_recipient(&req.bank_code_std, &req.account_num)
        || !fields::valid_bank_tran_id(&req.bank_tran_id)
        || !fields::valid_tran_dtime(&req.tran_dtime)
        || req.tran_amt.is_empty()
        || req.tran_amt.len() > 12
        || !req.tran_amt.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid(&ctx));
    }
    let found = if let Some(client) = &state.core_client {
        client
            .inquire_recipient(
                &ctx.request_id,
                &stats,
                req.bank_code_std.clone(),
                req.account_num.clone(),
            )
            .await
    } else {
        core::inquire_recipient(
            &state.db,
            &stats,
            req.bank_code_std.clone(),
            req.account_num.clone(),
        )
        .await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    let mut body = json!({"bank_tran_id": req.bank_tran_id, "bank_tran_date": fields::date(now),
        "bank_code_tran": BANK_CODE, "bank_name": BANK_NAME, "bank_rsp_code": "000", "bank_rsp_message": ""});
    match found {
        Ok(name) => {
            body.as_object_mut().unwrap().extend(json!({"bank_code_std": req.bank_code_std,
            "account_num_masked": fields::mask_account(&req.account_num), "account_holder_name": name,
            "tran_amt": req.tran_amt}).as_object().unwrap().clone());
            Ok(api::ok(&ctx, body))
        }
        Err(code) => {
            body.as_object_mut()
                .unwrap()
                .extend(rejection_body(code).as_object().unwrap().clone());
            Ok(api::respond(
                &ctx,
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "참가기관 거부",
                body,
            ))
        }
    }
}

fn payee(record: core::PayeeRecord) -> Value {
    json!({
        "payee_id": record.id.to_string(),
        "bank_code_std": record.bank_code,
        "bank_name": record.bank_name,
        "account_num": record.account_num,
        "account_holder_name": record.holder_name,
        "alias": record.alias.unwrap_or_default(),
        "registered_dtime": record.registered_dtime,
    })
}
#[derive(Deserialize)]
struct Create {
    bank_code_std: String,
    account_num: String,
    alias: Option<String>,
}

async fn register(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Json(req): crate::shared::api::Json<Create>,
) -> Result<Response, ApiError> {
    if !valid_recipient(&req.bank_code_std, &req.account_num)
        || req.alias.as_ref().is_some_and(|a| a.chars().count() > 40)
    {
        return Err(invalid(&ctx));
    }
    let command = core::RegisterPayeeCommand {
        customer_id: who.customer_id,
        customer_no: who.customer_no,
        session_id: who.session_id,
        bank_code: req.bank_code_std,
        account_num: req.account_num,
        alias: req.alias,
        ctx: ctx.clone(),
        now,
    };
    let result = if let Some(client) = &state.core_client {
        client
            .register_payee(&ctx.request_id, &stats, command)
            .await
    } else {
        core::register_payee(&state.db, &stats, command).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    match result {
        RegisterPayeeOutcome::Registered(record) => Ok(api::ok(&ctx, payee(record))),
        RegisterPayeeOutcome::Rejected(rejection) => Ok(api::respond(
            &ctx,
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::BANK_REJECTED,
            "참가기관 거부",
            rejection_body(rejection),
        )),
        RegisterPayeeOutcome::Duplicate => Err(ApiError::new(
            &ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "이미 등록된 수취인입니다",
        )),
    }
}
async fn list(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    let records = if let Some(client) = &state.core_client {
        client
            .list_payees(&ctx.request_id, &stats, who.customer_id)
            .await
    } else {
        core::list_payees(&state.db, &stats, who.customer_id).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    let list: Vec<Value> = records.into_iter().map(payee).collect();
    Ok(api::ok(
        &ctx,
        json!({"res_cnt": list.len().to_string(), "res_list": list}),
    ))
}
#[derive(Deserialize)]
struct Delete {
    payee_id: i64,
}
async fn delete(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Query(req): crate::shared::api::Query<Delete>,
) -> Result<Response, ApiError> {
    let command = core::DeletePayeeCommand {
        customer_id: who.customer_id,
        customer_no: who.customer_no,
        session_id: who.session_id,
        payee_id: req.payee_id,
        ctx: ctx.clone(),
        now,
    };
    let deleted = if let Some(client) = &state.core_client {
        client.delete_payee(&ctx.request_id, &stats, command).await
    } else {
        core::delete_payee(&state.db, &stats, command).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    if deleted {
        Ok(api::ok(&ctx, json!({})))
    } else {
        Err(ApiError::new(
            &ctx,
            StatusCode::NOT_FOUND,
            codes::NOT_FOUND,
            "수취인을 찾을 수 없습니다",
        ))
    }
}
