use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use serde_json::{Value, json};

use crate::shared::api::codes;
use crate::shared::api::fields::{self, BANK_CODE, BANK_NAME};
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

pub(super) struct StoredTransferResult {
    pub(super) status: String,
    pub(super) rsp_code: String,
    pub(super) response_json: Option<String>,
}

pub(super) struct TransferResultRecord {
    pub(super) org_bank_tran_id: String,
    pub(super) stored: Option<StoredTransferResult>,
}

pub(super) struct TransferCommand {
    pub(super) bank_tran_id: String,
    pub(super) fintech_use_num: String,
    pub(super) tran_amt: String,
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

pub(super) struct TransferOutcome {
    pub(super) status: StatusCode,
    pub(super) rsp_code: &'static str,
    pub(super) rsp_message: String,
    pub(super) body: Value,
}

pub(super) enum TransferAttempt {
    Done(TransferOutcome),
    Replayed(StoredTransferResult),
    Conflict,
}

pub(super) async fn read_results(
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
            records.push(TransferResultRecord {
                org_bank_tran_id,
                stored: row.map(|(status, rsp_code, response_json)| StoredTransferResult {
                    status,
                    rsp_code,
                    response_json,
                }),
            });
        }
        Ok(records)
    })
    .await
}

pub(super) async fn execute_transfer(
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

fn bank_part(plan: &TransferCommand, bank_rsp_code: &str, bank_rsp_message: &str) -> Value {
    json!({
        "bank_tran_id": plan.bank_tran_id,
        "bank_tran_date": fields::date(plan.now),
        "bank_code_tran": BANK_CODE,
        "bank_rsp_code": bank_rsp_code,
        "bank_rsp_message": bank_rsp_message,
        "bank_name": BANK_NAME,
        "fintech_use_num": plan.fintech_use_num,
        "tran_amt": plan.tran_amt,
    })
}

struct Rejection {
    status: StatusCode,
    rsp_code: &'static str,
    bank_rsp_code: &'static str,
    message: &'static str,
}

const fn rejection(
    status: StatusCode,
    rsp_code: &'static str,
    bank_rsp_code: &'static str,
    message: &'static str,
) -> Rejection {
    Rejection {
        status,
        rsp_code,
        bank_rsp_code,
        message,
    }
}

fn reject(
    s: &mut Session,
    plan: &TransferCommand,
    who: (Option<&str>, Option<&str>),
    r: Rejection,
) -> Result<TransferOutcome, DbError> {
    let (customer_no, account_no) = who;
    let Rejection {
        status,
        rsp_code,
        bank_rsp_code,
        message,
    } = r;
    let body = bank_part(plan, bank_rsp_code, message);
    finish(
        s,
        plan,
        "REJECTED",
        rsp_code,
        Some(bank_rsp_code),
        (&body, account_no),
        message,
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
    .payload(json!({ "endpoint": ENDPOINT, "http_status": status.as_u16(), "request_type": "TRANSFER", "tran_amt": plan.amount, "reason": message }));
    if let Some(c) = customer_no {
        event = event.customer(c);
    }
    if let Some(a) = account_no {
        event = event.account(a);
    }
    outbox::record(s, &event)?;
    s.commit()?;
    Ok(TransferOutcome {
        status,
        rsp_code,
        rsp_message: message.to_owned(),
        body,
    })
}

fn finish(
    s: &mut Session,
    plan: &TransferCommand,
    status: &str,
    rsp_code: &str,
    bank_rsp_code: Option<&str>,
    result: (&Value, Option<&str>),
    message: &str,
) -> Result<(), DbError> {
    let (body, account_no) = result;
    let stored =
        json!({ "rsp_message": message, "body": body, "account_no": account_no }).to_string();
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
            let stored = stored.map(|(hash, status, rsp_code, response_json)| {
                (
                    hash,
                    StoredTransferResult {
                        status,
                        rsp_code,
                        response_json,
                    },
                )
            });
            return match outcome::resolve_stored(claimed, stored, &plan.hash) {
                StoredResolution::Replay(stored) => Ok(TransferAttempt::Replayed(stored)),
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
            rejection(
                StatusCode::NOT_FOUND,
                codes::NOT_FOUND,
                "404",
                "출금계좌를 찾을 수 없습니다",
            ),
        )
        .map(TransferAttempt::Done);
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
            rejection(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "404",
                "입금계좌를 찾을 수 없습니다",
            ),
        )
        .map(TransferAttempt::Done);
    };
    if receiver_id == sender_id {
        return reject(
            s,
            plan,
            (cust, acct),
            rejection(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "403",
                "같은 계좌로는 이체할 수 없습니다",
            ),
        )
        .map(TransferAttempt::Done);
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
            rejection(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "403",
                "이체할 수 없는 계좌 상태입니다",
            ),
        )
        .map(TransferAttempt::Done);
    }
    let daily = ledger::lock_daily(s, sender_id, business_date(plan.now))?;
    if daily.transfer_out + plan.amount > plan.daily_limit {
        return reject(
            s,
            plan,
            (cust, acct),
            rejection(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "406",
                "1일 이체한도를 초과했습니다",
            ),
        )
        .map(TransferAttempt::Done);
    }
    if from.balance < plan.amount {
        return reject(
            s,
            plan,
            (cust, acct),
            rejection(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::BANK_REJECTED,
                "405",
                "잔액이 부족합니다",
            ),
        )
        .map(TransferAttempt::Done);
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

    let mut body = bank_part(plan, "000", "");
    if let Some(obj) = body.as_object_mut() {
        obj.extend(
            json!({
                "account_num_masked": fields::mask_account(&sender_no),
                "print_content": wd_print,
                "wd_limit_remain_amt": (plan.daily_limit - daily.transfer_out - plan.amount).min(MAX_AMOUNT).to_string(),
                "dps_bank_code_std": plan.recv_client_bank_code,
                "dps_bank_name": receiver_bank_name,
                "dps_account_num_masked": fields::mask_account(&plan.recv_client_account_num),
                "dps_print_content": dps_print,
                "dps_account_holder_name": receiver_name,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        );
    }
    finish(
        s,
        plan,
        "DONE",
        codes::SUCCESS,
        Some("000"),
        (&body, Some(&sender_no)),
        "",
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
    Ok(TransferAttempt::Done(TransferOutcome {
        status: StatusCode::OK,
        rsp_code: codes::SUCCESS,
        rsp_message: String::new(),
        body,
    }))
}
