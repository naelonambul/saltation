//! In-bank and external transfers and transfer results (spec F-14, F-16,
//! F-18, F-19; Money operation processing).
//!
//! One Oracle transaction per attempt: claim the idempotency key, lock
//! affected accounts in ascending ID order, check status, balance and the daily limit,
//! post through the ledger, record the outcome and its outbox event, commit.

pub(crate) mod core;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Extension, Router};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use self::core::{TransferAttempt, TransferRejectionReason, TransferStoredOutcome};
use crate::app::AppState;
use crate::shared::api::fields::{self, BANK_CODE, BANK_NAME};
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
    fn valid_accounts(&self) -> bool {
        self.fintech_use_num.chars().count() == 24
            && fields::valid_recipient(&self.recv_client_bank_code, &self.recv_client_account_num)
    }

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

fn bank_part(
    bank_tran_id: &str,
    occurred_at: DateTime<FixedOffset>,
    fintech_use_num: &str,
    tran_amt: i64,
    tran_amt_width: usize,
    bank_rsp_code: &str,
    bank_rsp_message: &str,
) -> Value {
    let tran_amt = tran_amt.to_string();
    json!({
        "bank_tran_id": bank_tran_id,
        "bank_tran_date": fields::date(occurred_at),
        "bank_code_tran": BANK_CODE,
        "bank_rsp_code": bank_rsp_code,
        "bank_rsp_message": bank_rsp_message,
        "bank_name": BANK_NAME,
        "fintech_use_num": fintech_use_num,
        "tran_amt": format!("{tran_amt:0>tran_amt_width$}"),
    })
}

struct TransferResponse {
    status: StatusCode,
    rsp_code: &'static str,
    rsp_message: &'static str,
    body: Value,
}

fn render(outcome: &TransferStoredOutcome) -> TransferResponse {
    match outcome {
        TransferStoredOutcome::Completed(completed) => {
            let mut body = bank_part(
                &completed.bank_tran_id,
                completed.occurred_at,
                &completed.fintech_use_num,
                completed.tran_amt,
                completed.tran_amt_width,
                "000",
                "",
            );
            body["account_num_masked"] = json!(fields::mask_account(&completed.sender_account_no));
            body["print_content"] = json!(completed.wd_print_content);
            body["wd_limit_remain_amt"] = json!(
                completed
                    .wd_limit_remain_amt
                    .min(core::MAX_AMOUNT)
                    .to_string()
            );
            body["dps_bank_code_std"] = json!(completed.recv_bank_code);
            body["dps_bank_name"] = json!(completed.recv_bank_name);
            body["dps_account_num_masked"] =
                json!(fields::mask_account(&completed.recv_account_num));
            body["dps_print_content"] = json!(completed.dps_print_content);
            body["dps_account_holder_name"] = json!(completed.recv_holder_name);
            TransferResponse {
                status: StatusCode::OK,
                rsp_code: codes::SUCCESS,
                rsp_message: "",
                body,
            }
        }
        TransferStoredOutcome::Rejected(rejected) => {
            let (bank_rsp_code, message) = match rejected.reason {
                TransferRejectionReason::SenderNotFound => ("404", "출금계좌를 찾을 수 없습니다"),
                TransferRejectionReason::ReceiverNotFound => ("404", "입금계좌를 찾을 수 없습니다"),
                TransferRejectionReason::SameAccount => ("403", "같은 계좌로는 이체할 수 없습니다"),
                TransferRejectionReason::AccountNotEligible => {
                    ("403", "이체할 수 없는 계좌 상태입니다")
                }
                TransferRejectionReason::DailyLimitExceeded => {
                    ("406", "1일 이체한도를 초과했습니다")
                }
                TransferRejectionReason::InsufficientBalance => ("405", "잔액이 부족합니다"),
            };
            let (status, rsp_code) = match rejected.reason {
                TransferRejectionReason::SenderNotFound => {
                    (StatusCode::NOT_FOUND, codes::NOT_FOUND)
                }
                _ => (StatusCode::UNPROCESSABLE_ENTITY, codes::BANK_REJECTED),
            };
            TransferResponse {
                status,
                rsp_code,
                rsp_message: message,
                body: bank_part(
                    &rejected.bank_tran_id,
                    rejected.occurred_at,
                    &rejected.fintech_use_num,
                    rejected.tran_amt,
                    rejected.tran_amt_width,
                    bank_rsp_code,
                    message,
                ),
            }
        }
    }
}

fn respond(ctx: &RequestContext, attempt: TransferAttempt) -> Result<Response, ApiError> {
    let (stored, replayed) = match attempt {
        TransferAttempt::Done(stored) => (stored, false),
        TransferAttempt::Replayed(stored) => (stored, true),
        TransferAttempt::Conflict => {
            return Err(ApiError::new(
                ctx,
                StatusCode::CONFLICT,
                codes::DUPLICATE_REQUEST,
                "같은 거래고유번호로 다른 요청이 이미 처리되었습니다",
            ));
        }
    };
    let rendered = render(&stored);
    let mut response = api::respond(
        ctx,
        rendered.status,
        rendered.rsp_code,
        rendered.rsp_message,
        rendered.body,
    );
    if replayed {
        let account_no = match stored {
            TransferStoredOutcome::Completed(completed) => Some(completed.sender_account_no),
            TransferStoredOutcome::Rejected(rejected) => rejected.account_no,
        };
        outcome::annotate(
            &mut response,
            account_no,
            Some("TRANSFER".into()),
            Some(true),
        );
    }
    Ok(response)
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
    if !req.valid_accounts() {
        return Err(invalid(
            &ctx,
            "출금계좌 또는 입금계좌 형식이 올바르지 않습니다",
        ));
    }
    let amount = match req.tran_amt.parse::<i64>() {
        Ok(a)
            if (1..=core::MAX_AMOUNT).contains(&a)
                && req.tran_amt.len() <= 12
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
        tran_amt_width: req.tran_amt.len(),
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
    let attempt = state
        .core
        .execute_transfer(&ctx.request_id, &stats, command)
        .await
        .map_err(|e| map_db_error(&ctx, &e))?;
    respond(&ctx, attempt)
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
    let records = state
        .core
        .read_transfer_results(&ctx.request_id, &stats, who.customer_id, org_bank_tran_ids)
        .await
        .map_err(|e| map_db_error(&ctx, &e))?;
    let list: Vec<Value> = tran_nos
        .into_iter()
        .zip(records)
        .map(|(tran_no, record)| match record.outcome {
            Some(stored) => {
                let mut item = render(&stored).body;
                item["tran_no"] = json!(tran_no);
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
    fn withdrawal_requires_valid_account_identifiers() {
        let mut req = sample("수취인", "", "");
        assert!(req.valid_accounts());
        for account in ["", "12345678901234567", "12A", "１"] {
            req.recv_client_account_num = account.into();
            assert!(!req.valid_accounts());
        }
        req.recv_client_account_num = "0123456789012345".into();
        assert!(req.valid_accounts());
        for bank in ["99", "0998", "9X8"] {
            req.recv_client_bank_code = bank.into();
            assert!(!req.valid_accounts());
        }
        req.recv_client_bank_code = "998".into();
        req.recv_client_account_num = "1".into();
        assert!(req.valid_accounts());
        for width in [23, 25] {
            req.fintech_use_num = "1".repeat(width);
            assert!(!req.valid_accounts());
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
