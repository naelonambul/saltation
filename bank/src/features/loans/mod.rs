//! Customer loans with atomic disbursement and repayment.

pub(crate) mod core;

use axum::extract::{State, rejection::JsonRejection};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::core::{Attempt, LoanDetail, LoanRejectionReason, LoanStoredOutcome, Operation, Plan};
use crate::app::AppState;
use crate::shared::api::{self, ApiError, codes, fields};
use crate::shared::auth::{self, AuthCustomer};
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::db::DbError;
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;

const MAX_AMOUNT: i64 = 999_999_999_999;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(core::ENDPOINT, post(open))
        .route("/v2.0/ext/loans/{id}", get(read))
        .route("/v2.0/ext/loans/{id}/repay", post(repay))
}

fn invalid(ctx: &RequestContext) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        "요청 항목 오류",
    )
}

fn db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    outcome::map_db_error(ctx, "loan", e)
}

fn numeric(v: &str) -> bool {
    !v.is_empty() && v.len() <= 12 && v.bytes().all(|c| c.is_ascii_digit())
}

fn require_scope(ctx: &RequestContext, who: &AuthCustomer, scope: &str) -> Result<(), ApiError> {
    if who.has_scope(scope) {
        Ok(())
    } else {
        Err(ApiError::new(
            ctx,
            StatusCode::FORBIDDEN,
            "O0003",
            "권한이 없습니다",
        ))
    }
}

async fn read(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Path(id): crate::shared::api::Path<String>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    let id = id.parse::<i64>().unwrap_or(-1);
    let detail = if let Some(client) = &state.core_client {
        client
            .read_loan_detail(&ctx.request_id, &stats, id, who.customer_id)
            .await
    } else {
        core::read_detail(&state.db, &stats, id, who.customer_id).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    detail
        .map(|detail| {
            let mut response = api::ok(&ctx, detail_body(&detail));
            outcome::annotate(&mut response, Some(detail.account_no), None, None);
            response
        })
        .ok_or_else(|| ApiError::new(&ctx, StatusCode::NOT_FOUND, codes::NOT_FOUND, "대상 없음"))
}

fn detail_body(detail: &LoanDetail) -> Value {
    json!({
        "loan_id": detail.id.to_string(),
        "fintech_use_num": detail.fintech_use_num,
        "account_num_masked": fields::mask_account(&detail.account_no),
        "product_name": detail.product_name,
        "principal_amt": detail.principal.to_string(),
        "balance_amt": detail.balance.to_string(),
        "account_issue_date": detail.opened_date,
        "maturity_date": detail.maturity_date,
        "account_state": if detail.status == "CLOSED" { "09" } else { "01" },
        "linked_fintech_use_num": detail.linked_fintech_use_num,
    })
}

#[derive(Deserialize)]
struct OpenRequest {
    bank_tran_id: String,
    fintech_use_num: String,
    terms_id: String,
    tran_amt: String,
    tran_dtime: String,
}
#[derive(Deserialize)]
struct RepayRequest {
    bank_tran_id: String,
    tran_amt: String,
    tran_dtime: String,
}

fn render_operation(
    ctx: &RequestContext,
    key: &str,
    request_type: &str,
    attempt: Attempt,
) -> Result<Response, ApiError> {
    let (stored_outcome, replayed) = match attempt {
        Attempt::Done(outcome) => (outcome, false),
        Attempt::Replayed(outcome) => (outcome, true),
        Attempt::Conflict => {
            return Err(ApiError::new(
                ctx,
                StatusCode::CONFLICT,
                codes::DUPLICATE_REQUEST,
                "중복 요청",
            ));
        }
    };
    let (status, code, bank_code, message, mut body, account_no, occurred_at) = match stored_outcome
    {
        LoanStoredOutcome::Completed {
            detail,
            occurred_at,
        } => (
            StatusCode::OK,
            codes::SUCCESS,
            "000",
            "",
            detail_body(&detail),
            Some(detail.account_no),
            occurred_at,
        ),
        LoanStoredOutcome::Rejected {
            account_no,
            reason,
            occurred_at,
        } => {
            let (status, code, bank_code, message) = match reason {
                LoanRejectionReason::OpeningTargetMissing | LoanRejectionReason::LoanMissing => {
                    (StatusCode::NOT_FOUND, codes::NOT_FOUND, "404", "대상 없음")
                }
                LoanRejectionReason::IneligibleFundingAccount
                | LoanRejectionReason::RepaymentAccountClosed => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::BANK_REJECTED,
                    "403",
                    "상품 거래 거부",
                ),
                LoanRejectionReason::InsufficientFunds => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::BANK_REJECTED,
                    "405",
                    "상품 거래 거부",
                ),
                LoanRejectionReason::OpeningAmountOutOfRange => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::BANK_REJECTED,
                    "407",
                    "상품 거래 거부",
                ),
                LoanRejectionReason::RepaymentExceedsBalance => (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::BANK_REJECTED,
                    "408",
                    "상품 거래 거부",
                ),
            };
            (
                status,
                code,
                bank_code,
                message,
                json!({}),
                account_no,
                occurred_at,
            )
        }
    };
    body.as_object_mut()
        .expect("operation response object")
        .extend([
            ("bank_tran_id".into(), json!(key)),
            ("bank_tran_date".into(), json!(fields::date(occurred_at))),
            ("bank_code_tran".into(), json!(fields::BANK_CODE)),
            ("bank_rsp_code".into(), json!(bank_code)),
            ("bank_rsp_message".into(), json!(message)),
            ("bank_name".into(), json!(fields::BANK_NAME)),
        ]);
    let mut response = api::respond(ctx, status, code, message, body);
    if replayed {
        outcome::annotate(
            &mut response,
            account_no,
            Some(request_type.into()),
            Some(true),
        );
    }
    Ok(response)
}

async fn respond_to_operation(
    state: AppState,
    stats: RequestStats,
    plan: Plan,
) -> Result<Response, ApiError> {
    let ctx = plan.ctx.clone();
    let request_type = plan.request_type();
    let key = plan.key.clone();
    let attempt = if let Some(client) = &state.core_client {
        client.execute_loan(&ctx.request_id, &stats, plan).await
    } else {
        core::execute(&state.db, &stats, plan).await
    }
    .map_err(|e| db_error(&ctx, &e))?;
    render_operation(&ctx, &key, request_type, attempt)
}

fn plan(
    ctx: RequestContext,
    now: DateTime<FixedOffset>,
    who: AuthCustomer,
    key: String,
    canonical: Value,
    operation: Operation,
) -> Plan {
    let mut ctx = ctx;
    ctx.device_id = ctx.device_id.or(who.device_id);
    Plan {
        ctx,
        now,
        customer: who.customer_id,
        customer_no: who.customer_no,
        session: who.session_id,
        key,
        hash: auth::hex(&Sha256::digest(canonical.to_string().as_bytes())),
        operation,
    }
}

async fn open(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    body: Result<Json<OpenRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "transfer")?;
    let Json(req) = body.map_err(|_| invalid(&ctx))?;
    let amount = req.tran_amt.parse::<i64>().unwrap_or(0);
    if !fields::valid_bank_tran_id(&req.bank_tran_id)
        || !fields::valid_tran_dtime(&req.tran_dtime)
        || !numeric(&req.terms_id)
        || !numeric(&req.tran_amt)
        || !(1..=MAX_AMOUNT).contains(&amount)
        || req.fintech_use_num.chars().count() != 24
    {
        return Err(invalid(&ctx));
    }
    let terms = req.terms_id.parse::<i64>().map_err(|_| invalid(&ctx))?;
    let canonical = json!(["LOAN_TAKE", req.fintech_use_num, req.terms_id, req.tran_amt]);
    respond_to_operation(
        state,
        stats,
        plan(
            ctx,
            now,
            who,
            req.bank_tran_id,
            canonical,
            Operation::Open {
                fin: req.fintech_use_num,
                terms,
                amount,
            },
        ),
    )
    .await
}

async fn repay(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Path(id): crate::shared::api::Path<String>,
    body: Result<Json<RepayRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "transfer")?;
    let Json(req) = body.map_err(|_| invalid(&ctx))?;
    let amount = req.tran_amt.parse::<i64>().unwrap_or(0);
    if !fields::valid_bank_tran_id(&req.bank_tran_id)
        || !fields::valid_tran_dtime(&req.tran_dtime)
        || !numeric(&req.tran_amt)
        || !(1..=MAX_AMOUNT).contains(&amount)
    {
        return Err(invalid(&ctx));
    }
    let id = id.parse::<i64>().unwrap_or(-1);
    respond_to_operation(
        state,
        stats,
        plan(
            ctx,
            now,
            who,
            req.bank_tran_id,
            json!(["LOAN_REPAY", id, req.tran_amt]),
            Operation::Repay { id, amount },
        ),
    )
    .await
}
