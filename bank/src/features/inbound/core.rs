use super::{DepositRequest, ENDPOINT};
use crate::shared::api::{codes, fields};
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome::{self, StoredResolution};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const SELECT_SENDER: SqlStmt = sql_stmt!("inbound.select_sender", "sql/select_sender.sql");
const SELECT_RECEIVER: SqlStmt = sql_stmt!("inbound.select_receiver", "sql/select_receiver.sql");
const INSERT_REQUEST: SqlStmt = sql_stmt!("inbound.insert_request", "sql/insert_request.sql");
const SELECT_STORED: SqlStmt = sql_stmt!("inbound.select_stored", "sql/select_stored.sql");
const FINISH_REQUEST: SqlStmt = sql_stmt!("inbound.finish_request", "sql/finish_request.sql");

#[derive(Serialize, Deserialize)]
pub(crate) struct Plan {
    pub(super) req: DepositRequest,
    pub(super) amount: i64,
    pub(super) hash: String,
    pub(super) scope: String,
    pub(super) institution_code: String,
    pub(super) ctx: RequestContext,
    pub(super) now: chrono::DateTime<chrono::FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Attempt {
    Done { success: bool, body: Value },
    Stored(String, String, Option<String>),
    Conflict,
    InvalidSender,
}

pub(crate) async fn execute(db: &Db, stats: &RequestStats, plan: Plan) -> Result<Attempt, DbError> {
    let plan = Arc::new(plan);
    outcome::run_with_deadlock_retry(db, stats, move |s| attempt(s, &plan)).await
}

fn finish(
    s: &mut Session,
    p: &Plan,
    body: Value,
    bank_code: &'static str,
    who: Option<(&str, &str)>,
    transfer_id: Option<i64>,
) -> Result<Attempt, DbError> {
    let success = bank_code == "000";
    let status = if success { "DONE" } else { "REJECTED" };
    let code = if success {
        codes::SUCCESS
    } else {
        codes::BANK_REJECTED
    };
    let message = if success { "" } else { "참가기관 거부" };
    let stored = json!({"body": body, "rsp_message": message, "account_no": who.map(|(_, a)| a), "customer_no": who.map(|(c, _)| c)})
        .to_string();
    s.execute(
        &FINISH_REQUEST,
        &[&status, &code, &bank_code, &stored, &p.ctx.request_id],
    )?;
    let mut event = Event::for_request(
        &p.ctx,
        "request.completed",
        p.now,
        "EXTERNAL",
        if success { "completed" } else { "rejected" },
    )
    .codes(code, Some(bank_code))
    .payload(json!({"endpoint": ENDPOINT, "http_status": if success {200} else {422}, "request_type": "INBOUND", "tran_amt": p.amount, "transfer_id": transfer_id}));
    if let Some((customer, account)) = who {
        event = event
            .customer(customer.to_owned())
            .account(account.to_owned());
    }
    outbox::record(s, &event)?;
    s.commit()?;
    Ok(Attempt::Done { success, body })
}
fn attempt(s: &mut Session, p: &Plan) -> Result<Attempt, DbError> {
    let item = &p.req.req_list[0];
    let listener = p.ctx.listener.as_str();
    if let Err(e) = s.execute(
        &INSERT_REQUEST,
        &[
            &p.ctx.request_id,
            &listener,
            &p.scope,
            &item.bank_tran_id,
            &p.hash,
            &item.bank_tran_id,
            &p.ctx.device_id,
            &p.ctx.ip,
            &p.ctx.region,
            &p.now,
        ],
    ) {
        if e.ora_code() != Some(1) {
            return Err(e);
        }
        s.rollback()?;
        let row: Option<(String, String, String, Option<String>)> =
            s.query_opt(&SELECT_STORED, &[&p.scope, &item.bank_tran_id])?;
        let claimed =
            outcome::claimed_elsewhere(s, &p.ctx.request_id, &p.scope, &item.bank_tran_id)?;
        let row = row.map(|(hash, status, code, body)| (hash, (status, code, body)));
        return match outcome::resolve_stored(claimed, row, &p.hash) {
            StoredResolution::Replay((status, code, body)) => {
                Ok(Attempt::Stored(status, code, body))
            }
            StoredResolution::Conflict => {
                outcome::conflict(
                    s,
                    &p.ctx,
                    p.now,
                    "INBOUND",
                    "EXTERNAL",
                    &item.bank_tran_id,
                    (None, None),
                    None,
                )?;
                Ok(Attempt::Conflict)
            }
        };
    }
    let sender: Option<(String, String)> = s.query_opt(
        &SELECT_SENDER,
        &[&p.institution_code, &p.req.cntr_account_num],
    )?;
    let Some((sender_name, bank_name)) = sender else {
        let stored = json!({"body": {}, "rsp_message": "요청 항목 오류"}).to_string();
        s.execute(
            &FINISH_REQUEST,
            &[
                &"REJECTED",
                &codes::INVALID_PARAMETER,
                &Option::<&str>::None,
                &stored,
                &p.ctx.request_id,
            ],
        )?;
        let event = Event::for_request(&p.ctx, "request.completed", p.now, "EXTERNAL", "rejected")
            .codes(codes::INVALID_PARAMETER, None)
            .payload(json!({"http_status": 400, "request_type": "INBOUND"}));
        outbox::record(s, &event)?;
        s.commit()?;
        return Ok(Attempt::InvalidSender);
    };
    let receiver: Option<(i64, String, String, String)> =
        s.query_opt(&SELECT_RECEIVER, &[&item.fintech_use_num])?;
    let mut result = json!({"tran_no": "1", "bank_tran_id": item.bank_tran_id, "bank_tran_date": fields::date(p.now),
        "bank_code_tran": fields::BANK_CODE, "bank_rsp_code": "000", "bank_rsp_message": "", "fintech_use_num": item.fintech_use_num,
        "print_content": item.print_content, "tran_amt": item.tran_amt});
    let mut locks = if let Some((id, account, _, name)) = &receiver {
        result["account_num_masked"] = json!(fields::mask_account(account));
        result["account_holder_name"] = json!(name.chars().take(50).collect::<String>());
        Some(ledger::lock_accounts(s, &[*id])?)
    } else {
        None
    };
    let bank_code = match (&receiver, &locks) {
        (None, _) => "404",
        (Some((id, _, _, _)), Some(locks))
            if locks
                .get(*id)
                .is_none_or(|a| a.status == "CLOSED" || a.subtype != "DEMAND") =>
        {
            "403"
        }
        _ => "000",
    };
    result["bank_rsp_code"] = json!(bank_code);
    result["bank_rsp_message"] = json!(match bank_code {
        "404" => "계좌 없음",
        "403" => "계좌 상태 오류",
        _ => "",
    });
    let body = json!({"wd_bank_code_std": p.institution_code, "wd_bank_name": bank_name.chars().take(20).collect::<String>(),
        "wd_account_num_masked": fields::mask_account(&p.req.cntr_account_num), "wd_print_content": p.req.wd_print_content,
        "wd_account_holder_name": sender_name.chars().take(50).collect::<String>(), "res_cnt": "1", "res_list": [result]});
    let who = receiver
        .as_ref()
        .map(|(_, a, c, _)| (c.as_str(), a.as_str()));
    if bank_code != "000" {
        return finish(s, p, body, bank_code, who, None);
    }
    let id = receiver.as_ref().expect("resolved receiver").0;
    let movement = Movement {
        terminal_id: None,
        kind: Kind::Inbound,
        payee_registered: None,
        request_id: Some(&p.ctx.request_id),
        ctx: Some(&p.ctx),
        bank_tran_id: Some(&item.bank_tran_id),
        amount: p.amount,
        channel: "EXTERNAL",
        occurred_at: p.now,
        legs: vec![Leg {
            account_id: id,
            customer_initiated: false,
            amount: p.amount,
            inout_type: "입금",
            tran_type: "대체",
            print_content: Some(item.print_content.clone()),
            counterparty_bank_code: Some(p.institution_code.clone()),
            counterparty_account_no: Some(p.req.cntr_account_num.clone()),
            counterparty_name: Some(sender_name),
            transfer_out: 0,
        }],
    };
    let posted = ledger::post(s, locks.as_mut().expect("receiver locked"), &movement)
        .map_err(outcome::ledger_error)?;
    finish(s, p, body, "000", who, Some(posted.transfer_id))
}
