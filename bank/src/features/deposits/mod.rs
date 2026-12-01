//! Term deposit products, atomic opening/closure and daily maturity settlement.

mod core;

pub use self::core::MaturityJob;

use axum::extract::{State, rejection::JsonRejection};
use axum::http::{HeaderValue, StatusCode, header::CACHE_CONTROL};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::core::{Attempt, Operation, Plan};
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
        .route("/v2.0/ext/products", get(products))
        .route(core::ENDPOINT, post(open))
        .route("/v2.0/ext/deposits/{id}", get(read))
        .route("/v2.0/ext/deposits/{id}/close", post(close))
}

pub fn identity_router() -> Router<AppState> {
    Router::new().route("/internal/v1/deposits/{id}/identity", get(identity))
}

async fn identity(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Path(id): crate::shared::api::Path<String>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    let deposit_id = id
        .parse::<i64>()
        .ok()
        .filter(|_| numeric(&id))
        .unwrap_or(-1);
    let identity = core::identity(&state.db, &stats, deposit_id, who.customer_id)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    let Some(identity) = identity else {
        return Err(ApiError::new(
            &ctx,
            StatusCode::NOT_FOUND,
            codes::NOT_FOUND,
            "대상 없음",
        ));
    };
    // Unlike public account reads, this response carries no telemetry annotation.
    let mut response = api::ok(
        &ctx,
        json!({
            "deposit_id": deposit_id.to_string(),
            "term_account_no": identity.term_account_no,
            "linked_account_no": identity.linked_account_no,
        }),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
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
    outcome::map_db_error(ctx, "deposit", e)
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

async fn products(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "inquiry")?;
    let rows = core::products(&state.db, &stats)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    let mut list: Vec<Value> = Vec::new();
    for product in rows {
        if list.last().is_none_or(|v| {
            v["product_id"].as_str().and_then(|x| x.parse::<i64>().ok()) != Some(product.product_id)
        }) {
            list.push(json!({
                "product_id": product.product_id.to_string(),
                "product_type": product.product_type,
                "product_name": product.product_name,
                "terms_list": []
            }));
        }
        list.last_mut().expect("product")["terms_list"]
            .as_array_mut()
            .expect("terms")
            .push(json!({
                "terms_id": product.terms_id.to_string(),
                "term_months": product.term_months.map(|v| v.to_string()).unwrap_or_default(),
                "min_amt": product.min_amount.to_string(),
                "max_amt": product.max_amount.to_string(),
                "early_close_yn": product.early_close
            }));
    }
    Ok(api::ok(
        &ctx,
        json!({"res_cnt": list.len().to_string(), "res_list": list}),
    ))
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
    let detail = core::read(&state.db, &stats, id, who.customer_id)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    detail
        .map(|detail| {
            let mut response = api::ok(&ctx, detail.body);
            outcome::annotate(&mut response, Some(detail.account_no), None, None);
            response
        })
        .ok_or_else(|| ApiError::new(&ctx, StatusCode::NOT_FOUND, codes::NOT_FOUND, "대상 없음"))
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
struct CloseRequest {
    bank_tran_id: String,
    tran_dtime: String,
}

fn replay(
    ctx: &RequestContext,
    request_type: &str,
    attempt: Attempt,
) -> Result<Response, ApiError> {
    match attempt {
        Attempt::Done(o) => Ok(api::respond(ctx, o.status, o.code, o.message, o.body)),
        Attempt::Conflict => Err(ApiError::new(
            ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "중복 요청",
        )),
        Attempt::Replayed(result) => {
            let stored: Value = result
                .response_json
                .as_deref()
                .and_then(|r| serde_json::from_str(r).ok())
                .unwrap_or(Value::Null);
            let code = codes::known(&result.code).unwrap_or(codes::SYSTEM_ERROR);
            let http = if result.status == "DONE" {
                StatusCode::OK
            } else if code == codes::NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            let mut response = api::respond(
                ctx,
                http,
                code,
                stored["rsp_message"].as_str().unwrap_or(""),
                stored["body"].clone(),
            );
            outcome::annotate(
                &mut response,
                stored["account_no"].as_str().map(str::to_owned),
                Some(request_type.into()),
                Some(true),
            );
            Ok(response)
        }
    }
}

async fn respond_to_operation(
    state: AppState,
    stats: RequestStats,
    plan: Plan,
) -> Result<Response, ApiError> {
    let ctx = plan.ctx.clone();
    let request_type = plan.request_type();
    let attempt = core::execute(&state.db, &stats, plan)
        .await
        .map_err(|e| db_error(&ctx, &e))?;
    replay(&ctx, request_type, attempt)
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
    let canonical = json!(["TERM_OPEN", req.fintech_use_num, req.terms_id, req.tran_amt]);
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

async fn close(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Path(id): crate::shared::api::Path<String>,
    body: Result<Json<CloseRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    require_scope(&ctx, &who, "transfer")?;
    let Json(req) = body.map_err(|_| invalid(&ctx))?;
    if !fields::valid_bank_tran_id(&req.bank_tran_id) || !fields::valid_tran_dtime(&req.tran_dtime)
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
            json!(["TERM_CLOSE", id]),
            Operation::Close { id },
        ),
    )
    .await
}
