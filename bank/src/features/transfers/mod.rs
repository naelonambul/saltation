//! In-bank and external transfers and transfer results (spec F-14, F-16,
//! F-18, F-19; Money operation processing).
//!
//! One Oracle transaction per attempt: claim the idempotency key, lock
//! affected accounts in ascending ID order, check status, balance and the daily limit,
//! post through the ledger, record the outcome and its outbox event, commit.

mod core;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::core::StoredTransferResult;
use crate::app::AppState;
use crate::shared::api::fields;
use crate::shared::api::{self, ApiError, codes};
use crate::shared::auth::{self, AuthCustomer};
use crate::shared::context::{BusinessTime, RequestContext};
use crate::shared::db::DbError;
use crate::shared::outcome;
use crate::shared::telemetry::RequestStats;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2.0/transfer/withdraw/fin_num", post(withdraw))
        .route("/v2.0/transfer/result", post(result))
}

#[derive(Debug, Clone, Deserialize)]
struct WithdrawRequest {
    bank_tran_id: String,
    fintech_use_num: String,
    tran_amt: String,
    tran_dtime: String,
    #[serde(default)]
    wd_print_content: String,
    #[serde(default)]
    dps_print_content: String,
    transfer_purpose: String,
    recv_client_name: String,
    recv_client_bank_code: String,
    recv_client_account_num: String,
}

impl WithdrawRequest {
    /// SHA-256 of the fields that define the movement (spec F-18).
    fn hash(&self) -> String {
        let canonical = json!([
            &self.fintech_use_num,
            self.tran_amt,
            &self.recv_client_bank_code,
            &self.recv_client_account_num,
            &self.recv_client_name,
            &self.wd_print_content,
            &self.dps_print_content,
            &self.transfer_purpose,
        ])
        .to_string();
        auth::hex(&Sha256::digest(canonical.as_bytes()))
    }
}

fn invalid(ctx: &RequestContext, message: &str) -> ApiError {
    ApiError::new(
        ctx,
        StatusCode::BAD_REQUEST,
        codes::INVALID_PARAMETER,
        message,
    )
}

fn map_db_error(ctx: &RequestContext, e: &DbError) -> ApiError {
    outcome::map_db_error(ctx, "transfer", e)
}

fn replay(ctx: &RequestContext, a: core::TransferAttempt) -> Result<Response, ApiError> {
    match a {
        core::TransferAttempt::Done(o) => Ok(api::respond(
            ctx,
            o.status,
            o.rsp_code,
            o.rsp_message,
            o.body,
        )),
        core::TransferAttempt::Conflict => Err(ApiError::new(
            ctx,
            StatusCode::CONFLICT,
            codes::DUPLICATE_REQUEST,
            "같은 거래고유번호로 다른 요청이 이미 처리되었습니다",
        )),
        core::TransferAttempt::Replayed(StoredTransferResult {
            status,
            rsp_code,
            response_json,
        }) => {
            let stored: Value = response_json
                .as_deref()
                .and_then(|r| serde_json::from_str(r).ok())
                .unwrap_or(Value::Null);
            let code = codes::known(&rsp_code).unwrap_or(codes::SYSTEM_ERROR);
            let http = if status == "DONE" {
                StatusCode::OK
            } else if stored["body"]["bank_rsp_code"] == "404" && code == codes::NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            let message = stored["rsp_message"].as_str().unwrap_or("").to_owned();
            let mut response = api::respond(ctx, http, code, message, stored["body"].clone());
            outcome::annotate(
                &mut response,
                stored["account_no"].as_str().map(str::to_owned),
                Some("TRANSFER".into()),
                Some(true),
            );
            Ok(response)
        }
    }
}

async fn withdraw(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Json(req): crate::shared::api::Json<WithdrawRequest>,
) -> Result<Response, ApiError> {
    let mut ctx = ctx;
    ctx.device_id = ctx.device_id.or_else(|| who.device_id.clone());
    if !who.has_scope("transfer") {
        return Err(ApiError::new(
            &ctx,
            StatusCode::FORBIDDEN,
            codes::UNAUTHORIZED,
            "권한이 없습니다",
        ));
    }
    if !fields::valid_bank_tran_id(&req.bank_tran_id) || !fields::valid_tran_dtime(&req.tran_dtime)
    {
        return Err(invalid(
            &ctx,
            "bank_tran_id 또는 tran_dtime 형식이 올바르지 않습니다",
        ));
    }
    if req.transfer_purpose != "TR" {
        return Err(invalid(&ctx, "transfer_purpose는 TR이어야 합니다"));
    }
    let amount = match req.tran_amt.parse::<i64>() {
        Ok(a)
            if (1..=core::MAX_AMOUNT).contains(&a)
                && req.tran_amt.chars().all(|c| c.is_ascii_digit()) =>
        {
            a
        }
        _ => {
            return Err(invalid(
                &ctx,
                "tran_amt는 1 이상 12자리 이하의 숫자여야 합니다",
            ));
        }
    };

    let command = core::TransferCommand {
        hash: req.hash(),
        bank_tran_id: req.bank_tran_id,
        fintech_use_num: req.fintech_use_num,
        tran_amt: req.tran_amt,
        wd_print_content: req.wd_print_content,
        dps_print_content: req.dps_print_content,
        recv_client_bank_code: req.recv_client_bank_code,
        recv_client_account_num: req.recv_client_account_num,
        amount,
        daily_limit: state.limits.transfer_daily,
        customer_id: who.customer_id,
        customer_no: who.customer_no.clone(),
        session_id: who.session_id.clone(),
        ctx: ctx.clone(),
        now,
    };
    match core::execute_transfer(&state.db, &stats, command).await {
        Ok(a) => replay(&ctx, a),
        Err(e) => Err(map_db_error(&ctx, &e)),
    }
}

#[derive(Debug, Deserialize)]
struct ResultItem {
    tran_no: String,
    org_bank_tran_id: String,
}

#[derive(Debug, Deserialize)]
struct ResultRequest {
    req_list: Vec<ResultItem>,
}

async fn result(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    crate::shared::api::Json(req): crate::shared::api::Json<ResultRequest>,
) -> Result<Response, ApiError> {
    if req.req_list.is_empty() || req.req_list.len() > 25 {
        return Err(invalid(&ctx, "req_list는 1건 이상 25건 이하여야 합니다"));
    }
    let (tran_nos, org_bank_tran_ids): (Vec<_>, Vec<_>) = req
        .req_list
        .into_iter()
        .map(|item| (item.tran_no, item.org_bank_tran_id))
        .unzip();
    let records = core::read_results(&state.db, &stats, who.customer_id, org_bank_tran_ids)
        .await
        .map_err(|e| map_db_error(&ctx, &e))?;
    let list: Vec<Value> = tran_nos
        .into_iter()
        .zip(records)
        .map(|(tran_no, record)| match record.stored {
            Some(result) => {
                let stored: Value = result
                    .response_json
                    .as_deref()
                    .and_then(|r| serde_json::from_str(r).ok())
                    .unwrap_or(Value::Null);
                let mut item = stored["body"].clone();
                if let Some(o) = item.as_object_mut() {
                    o.insert("tran_no".into(), json!(tran_no));
                }
                item
            }
            None => json!({
                "tran_no": tran_no,
                "bank_tran_id": record.org_bank_tran_id,
                "bank_rsp_code": "404",
                "bank_rsp_message": "거래를 찾을 수 없습니다",
            }),
        })
        .collect();
    Ok(api::ok(
        &ctx,
        json!({ "res_cnt": list.len().to_string(), "res_list": list }),
    ))
}

#[cfg(test)]
mod tests {
    use super::WithdrawRequest;

    fn sample(recv_name: &str, wd_print: &str, dps_print: &str) -> WithdrawRequest {
        WithdrawRequest {
            bank_tran_id: "M202600001U000000001".into(),
            fintech_use_num: "199000000000000000000001".into(),
            tran_amt: "10000".into(),
            tran_dtime: "20261123060000".into(),
            wd_print_content: wd_print.into(),
            dps_print_content: dps_print.into(),
            transfer_purpose: "TR".into(),
            recv_client_name: recv_name.into(),
            recv_client_bank_code: "099".into(),
            recv_client_account_num: "110123456789".into(),
        }
    }

    #[test]
    fn withdraw_hash_prevents_pipe_delimiter_collisions() {
        let a = sample("ALPHA|BETA", "memo", "");
        let b = sample("ALPHA", "BETA|memo", "");
        let c = sample("ALPHA", "BETA", "memo");
        let d = sample("ALPHA|BETA", "memo", "");
        assert_eq!(a.hash(), d.hash());
        assert_ne!(a.hash(), b.hash());
        assert_ne!(b.hash(), c.hash());
        assert_ne!(a.hash(), c.hash());
    }
}
