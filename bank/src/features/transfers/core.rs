use std::sync::Arc;

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::shared::api::codes;
use crate::shared::api::fields::{BANK_CODE, BANK_NAME};
use crate::shared::clock::business_date;
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome::{self, StoredResolution};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const INSERT_REQUEST: SqlStmt = sql_stmt!("transfers.insert_request", "sql/insert_request.sql");
const FINISH_REQUEST: SqlStmt = sql_stmt!("transfers.finish_request", "sql/finish_request.sql");
const SELECT_STORED: SqlStmt = sql_stmt!("transfers.select_stored", "sql/select_stored.sql");
const SELECT_SENDER: SqlStmt = sql_stmt!("transfers.select_sender", "sql/select_sender.sql");
const SELECT_RECEIVER: SqlStmt = sql_stmt!("transfers.select_receiver", "sql/select_receiver.sql");
const SELECT_EXTERNAL: SqlStmt = sql_stmt!("transfers.select_external", "sql/select_external.sql");
const REGISTERED: SqlStmt = sql_stmt!("transfers.registered", "sql/registered.sql");

const SELECT_RESULT: SqlStmt = sql_stmt!("transfers.select_result", "sql/select_result.sql");

pub(super) const MAX_AMOUNT: i64 = 999_999_999_999;
const ENDPOINT: &str = "/v2.0/transfer/withdraw/fin_num";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum TransferRejectionReason {
    SenderNotFound,
    ReceiverNotFound,
    SameAccount,
    AccountNotEligible,
    DailyLimitExceeded,
    InsufficientBalance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TransferCompleted {
    pub(super) bank_tran_id: String,
    pub(super) occurred_at: DateTime<FixedOffset>,
    pub(super) fintech_use_num: String,
    pub(super) tran_amt: i64,
    pub(super) tran_amt_width: usize,
    pub(super) sender_account_no: String,
    pub(super) wd_print_content: String,
    pub(super) wd_limit_remain_amt: i64,
    pub(super) recv_bank_code: String,
    pub(super) recv_bank_name: String,
    pub(super) recv_account_num: String,
    pub(super) dps_print_content: String,
    pub(super) recv_holder_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TransferRejected {
    pub(super) bank_tran_id: String,
    pub(super) occurred_at: DateTime<FixedOffset>,
    pub(super) fintech_use_num: String,
    pub(super) tran_amt: i64,
    pub(super) tran_amt_width: usize,
    pub(super) account_no: Option<String>,
    pub(super) reason: TransferRejectionReason,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum TransferStoredOutcome {
    Completed(TransferCompleted),
    Rejected(TransferRejected),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TransferResultRecord {
    pub(super) org_bank_tran_id: String,
    pub(super) outcome: Option<TransferStoredOutcome>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TransferCommand {
    pub(super) bank_tran_id: String,
    pub(super) fintech_use_num: String,
    pub(super) tran_amt_width: usize,
    pub(super) wd_print_content: String,
    pub(super) dps_print_content: String,
    pub(super) recv_client_bank_code: String,
    pub(super) recv_client_account_num: String,
    pub(super) amount: i64,
    pub(super) daily_limit: i64,
    pub(super) hash: String,
    pub(super) customer_id: i64,
    pub(super) customer_no: String,
    pub(super) session_id: String,
    pub(super) ctx: RequestContext,
    pub(super) now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum TransferAttempt {
    Done(TransferStoredOutcome),
    Replayed(TransferStoredOutcome),
    Conflict,
}

fn decode_outcome(response_json: &str) -> Result<TransferStoredOutcome, DbError> {
    serde_json::from_str(response_json)
        .map_err(|e| DbError::Config(format!("transfer outcome JSON: {e}")))
}

pub(crate) async fn read_results(
    db: &Db,
    stats: &RequestStats,
    customer_id: i64,
    org_bank_tran_ids: Vec<String>,
) -> Result<Vec<TransferResultRecord>, DbError> {
    let scope = format!("C:{customer_id}");
    db.run_in(stats, move |s| {
        let mut records = Vec::with_capacity(org_bank_tran_ids.len());
        for org_bank_tran_id in org_bank_tran_ids {
            let row: Option<(String, String, Option<String>)> =
                s.query_opt(&SELECT_RESULT, &[&scope, &org_bank_tran_id])?;
            let outcome = row
                .and_then(|(_, _, response_json)| response_json)
                .as_deref()
                .map(decode_outcome)
                .transpose()?;
            records.push(TransferResultRecord {
                org_bank_tran_id,
                outcome,
            });
        }
        Ok(records)
    })
    .await
}

pub(crate) async fn execute_transfer(
    db: &Db,
    stats: &RequestStats,
    command: TransferCommand,
) -> Result<TransferAttempt, DbError> {
    let plan = Arc::new(command);
    outcome::run_with_deadlock_retry(db, stats, move |s| attempt(s, &plan)).await
}

fn truncate(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn reject(
    s: &mut Session,
    plan: &TransferCommand,
    who: (Option<&str>, Option<&str>),
    reason: TransferRejectionReason,
) -> Result<TransferAttempt, DbError> {
    let (customer_no, account_no) = who;
    let (http_status, rsp_code, bank_rsp_code, event_reason) = match reason {
        TransferRejectionReason::SenderNotFound => {
            (404, codes::NOT_FOUND, "404", "출금계좌를 찾을 수 없습니다")
        }
        TransferRejectionReason::ReceiverNotFound => (
            422,
            codes::BANK_REJECTED,
            "404",
            "입금계좌를 찾을 수 없습니다",
        ),
        TransferRejectionReason::SameAccount => (
            422,
            codes::BANK_REJECTED,
            "403",
            "같은 계좌로는 이체할 수 없습니다",
        ),
        TransferRejectionReason::AccountNotEligible => (
            422,
            codes::BANK_REJECTED,
            "403",
            "이체할 수 없는 계좌 상태입니다",
        ),
        TransferRejectionReason::DailyLimitExceeded => (
            422,
            codes::BANK_REJECTED,
            "406",
            "1일 이체한도를 초과했습니다",
        ),
        TransferRejectionReason::InsufficientBalance => {
            (422, codes::BANK_REJECTED, "405", "잔액이 부족합니다")
        }
    };
    let stored_outcome = TransferStoredOutcome::Rejected(TransferRejected {
        bank_tran_id: plan.bank_tran_id.clone(),
        occurred_at: plan.now,
        fintech_use_num: plan.fintech_use_num.clone(),
        tran_amt: plan.amount,
        tran_amt_width: plan.tran_amt_width,
        account_no: account_no.map(str::to_owned),
        reason,
    });
    finish(
        s,
        plan,
        "REJECTED",
        rsp_code,
        Some(bank_rsp_code),
        &stored_outcome,
    )?;
    let mut event = Event::for_request(
        &plan.ctx,
        "request.completed",
        plan.now,
        "MOBILE",
        "rejected",
    )
    .customer(plan.customer_no.clone())
    .session(plan.session_id.clone())
    .codes(rsp_code, Some(bank_rsp_code))
    .payload(json!({ "endpoint": ENDPOINT, "http_status": http_status, "request_type": "TRANSFER", "tran_amt": plan.amount, "reason": event_reason }));
    if let Some(c) = customer_no {
        event = event.customer(c);
    }
    if let Some(a) = account_no {
        event = event.account(a);
    }
    outbox::record(s, &event)?;
    s.commit()?;
    Ok(TransferAttempt::Done(stored_outcome))
}

fn finish(
    s: &mut Session,
    plan: &TransferCommand,
    status: &str,
    rsp_code: &str,
    bank_rsp_code: Option<&str>,
    stored_outcome: &TransferStoredOutcome,
) -> Result<(), DbError> {
    let stored = serde_json::to_string(stored_outcome)
        .map_err(|e| DbError::Config(format!("transfer outcome JSON: {e}")))?;
    s.execute(
        &FINISH_REQUEST,
        &[
            &status,
            &rsp_code,
            &bank_rsp_code,
            &stored,
            &plan.ctx.request_id,
        ],
    )?;
    Ok(())
}

fn attempt(s: &mut Session, plan: &TransferCommand) -> Result<TransferAttempt, DbError> {
    let ctx = &plan.ctx;
    let scope = format!("C:{}", plan.customer_id);
    let human = ctx.listener.as_str();
    if let Err(e) = s.execute(
        &INSERT_REQUEST,
        &[
            &ctx.request_id,
            &human,
            &scope,
            &plan.bank_tran_id,
            &plan.hash,
            &plan.bank_tran_id,
            &plan.session_id,
            &ctx.device_id,
            &ctx.ip,
            &ctx.region,
            &plan.now,
        ],
    ) {
        if e.ora_code() == Some(1) {
            s.rollback()?;
            let stored: Option<(String, String, String, Option<String>)> =
                s.query_opt(&SELECT_STORED, &[&scope, &plan.bank_tran_id])?;
            let claimed =
                outcome::claimed_elsewhere(s, &ctx.request_id, &scope, &plan.bank_tran_id)?;
            let stored = stored.map(|(hash, _, _, response_json)| (hash, response_json));
            return match outcome::resolve_stored(claimed, stored, &plan.hash) {
                StoredResolution::Replay(response_json) => {
                    let response_json = response_json
                        .ok_or_else(|| DbError::Config("stored transfer outcome missing".into()))?;
                    decode_outcome(&response_json).map(TransferAttempt::Replayed)
                }
                StoredResolution::Conflict => {
                    outcome::conflict(
                        s,
                        ctx,
                        plan.now,
                        "TRANSFER",
                        "MOBILE",
                        &plan.bank_tran_id,
                        (Some(&plan.customer_no), Some(&plan.session_id)),
                        None,
                    )?;
                    Ok(TransferAttempt::Conflict)
                }
            };
        }
        return Err(e);
    }

    let sender: Option<(i64, String, String, String)> =
        s.query_opt(&SELECT_SENDER, &[&plan.fintech_use_num, &plan.customer_id])?;
    let Some((sender_id, sender_no, customer_no, sender_name)) = sender else {
        return reject(
            s,
            plan,
            (None, None),
            TransferRejectionReason::SenderNotFound,
        );
    };
    let cust = Some(customer_no.as_str());
    let acct = Some(sender_no.as_str());
    let external = plan.recv_client_bank_code != BANK_CODE;
    let receiver: Option<(i64, String, String, String)> = if external {
        let row: Option<(String, String)> = s.query_opt(
            &SELECT_EXTERNAL,
            &[&plan.recv_client_bank_code, &plan.recv_client_account_num],
        )?;
        row.map(|(name, bank)| (0, String::new(), name, bank))
    } else {
        let row: Option<(i64, String, String)> =
            s.query_opt(&SELECT_RECEIVER, &[&plan.recv_client_account_num])?;
        row.map(|(id, customer, name)| (id, customer, name, BANK_NAME.to_owned()))
    };
    let Some((receiver_id, receiver_customer, receiver_name, receiver_bank_name)) = receiver else {
        return reject(
            s,
            plan,
            (cust, acct),
            TransferRejectionReason::ReceiverNotFound,
        );
    };
    if receiver_id == sender_id {
        return reject(s, plan, (cust, acct), TransferRejectionReason::SameAccount);
    }

    let ids = if external {
        vec![sender_id]
    } else {
        vec![sender_id, receiver_id]
    };
    let registered: i64 = s.query_row(
        &REGISTERED,
        &[
            &plan.customer_id,
            &plan.recv_client_bank_code,
            &plan.recv_client_account_num,
        ],
    )?;
    let mut locks = ledger::lock_accounts(s, &ids)?;
    let from = locks
        .get(sender_id)
        .cloned()
        .ok_or_else(|| DbError::Config("locked sender missing".into()))?;
    let receiver_invalid = !external
        && locks
            .get(receiver_id)
            .is_none_or(|to| to.status == "CLOSED" || to.subtype != "DEMAND");
    if from.status == "CLOSED" || from.subtype != "DEMAND" || receiver_invalid {
        return reject(
            s,
            plan,
            (cust, acct),
            TransferRejectionReason::AccountNotEligible,
        );
    }
    let daily = ledger::lock_daily(s, sender_id, business_date(plan.now))?;
    if daily.transfer_out + plan.amount > plan.daily_limit {
        return reject(
            s,
            plan,
            (cust, acct),
            TransferRejectionReason::DailyLimitExceeded,
        );
    }
    if from.balance < plan.amount {
        return reject(
            s,
            plan,
            (cust, acct),
            TransferRejectionReason::InsufficientBalance,
        );
    }

    let wd_print = if plan.wd_print_content.is_empty() {
        truncate(&receiver_name, 14)
    } else {
        truncate(&plan.wd_print_content, 14)
    };
    let dps_print = if plan.dps_print_content.is_empty() {
        truncate(&sender_name, 20)
    } else {
        truncate(&plan.dps_print_content, 20)
    };
    let mut movement = Movement {
        terminal_id: None,
        kind: Kind::Transfer,
        payee_registered: Some(registered > 0),
        request_id: Some(&ctx.request_id),
        ctx: Some(ctx),
        bank_tran_id: Some(&plan.bank_tran_id),
        amount: plan.amount,
        channel: "MOBILE",
        occurred_at: plan.now,
        legs: vec![
            Leg {
                account_id: sender_id,
                customer_initiated: true,
                amount: -plan.amount,
                inout_type: "출금",
                tran_type: "대체",
                print_content: Some(wd_print.clone()),
                counterparty_bank_code: Some(plan.recv_client_bank_code.clone()),
                counterparty_account_no: Some(plan.recv_client_account_num.clone()),
                counterparty_name: Some(receiver_name.clone()),
                transfer_out: plan.amount,
            },
            Leg {
                account_id: receiver_id,
                customer_initiated: receiver_customer == customer_no,
                amount: plan.amount,
                inout_type: "입금",
                tran_type: "대체",
                print_content: Some(dps_print.clone()),
                counterparty_bank_code: Some(BANK_CODE.into()),
                counterparty_account_no: Some(sender_no.clone()),
                counterparty_name: Some(sender_name.clone()),
                transfer_out: 0,
            },
        ],
    };
    if external {
        movement.legs.truncate(1);
    }
    let posted = ledger::post(s, &mut locks, &movement).map_err(outcome::ledger_error)?;

    let stored_outcome = TransferStoredOutcome::Completed(TransferCompleted {
        bank_tran_id: plan.bank_tran_id.clone(),
        occurred_at: plan.now,
        fintech_use_num: plan.fintech_use_num.clone(),
        tran_amt: plan.amount,
        tran_amt_width: plan.tran_amt_width,
        sender_account_no: sender_no.clone(),
        wd_print_content: wd_print,
        wd_limit_remain_amt: plan.daily_limit - daily.transfer_out - plan.amount,
        recv_bank_code: plan.recv_client_bank_code.clone(),
        recv_bank_name: receiver_bank_name,
        recv_account_num: plan.recv_client_account_num.clone(),
        dps_print_content: dps_print,
        recv_holder_name: receiver_name,
    });
    finish(
        s,
        plan,
        "DONE",
        codes::SUCCESS,
        Some("000"),
        &stored_outcome,
    )?;
    let event = Event::for_request(ctx, "request.completed", plan.now, "MOBILE", "completed")
        .customer(customer_no.clone())
        .account(sender_no.clone())
        .session(plan.session_id.clone())
        .codes(codes::SUCCESS, Some("000"))
        .payload(json!({
            "endpoint": ENDPOINT,
            "http_status": 200,
            "request_type": "TRANSFER",
            "tran_amt": plan.amount,
            "transfer_id": posted.transfer_id,
            "counterparty_bank_code": plan.recv_client_bank_code,
            "counterparty_account_no": plan.recv_client_account_num,
        }));
    outbox::record(s, &event)?;
    s.commit()?;
    Ok(TransferAttempt::Done(stored_outcome))
}
