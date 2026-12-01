use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::shared::api::{codes, fields::BANK_CODE};
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::outbox::{self, Event};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const SELECT_INTERNAL: SqlStmt = sql_stmt!("payees.select_internal", "sql/select_internal.sql");
const SELECT_EXTERNAL: SqlStmt = sql_stmt!("payees.select_external", "sql/select_external.sql");
const INSERT_PAYEE: SqlStmt = sql_stmt!("payees.insert_payee", "sql/insert_payee.sql");
const LIST_PAYEES: SqlStmt = sql_stmt!("payees.list_payees", "sql/list_payees.sql");
const SELECT_PAYEE: SqlStmt = sql_stmt!("payees.select_payee", "sql/select_payee.sql");
const DELETE_PAYEE: SqlStmt = sql_stmt!("payees.delete_payee", "sql/delete_payee.sql");
const CHANNEL: &str = "MOBILE";

type PayeeRow = (i64, String, String, String, String, Option<String>, String);

#[derive(Serialize, Deserialize)]
pub(crate) struct PayeeRecord {
    pub(super) id: i64,
    pub(super) bank_code: String,
    pub(super) bank_name: String,
    pub(super) account_num: String,
    pub(super) holder_name: String,
    pub(super) alias: Option<String>,
    pub(super) registered_dtime: String,
}

impl PayeeRecord {
    fn from_row(row: PayeeRow) -> Self {
        let (id, bank_code, bank_name, account_num, holder_name, alias, registered_dtime) = row;
        Self {
            id,
            bank_code,
            bank_name,
            account_num,
            holder_name,
            alias,
            registered_dtime,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RegisterPayeeCommand {
    pub(super) customer_id: i64,
    pub(super) customer_no: String,
    pub(super) session_id: String,
    pub(super) bank_code: String,
    pub(super) account_num: String,
    pub(super) alias: Option<String>,
    pub(super) ctx: RequestContext,
    pub(super) now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DeletePayeeCommand {
    pub(super) customer_id: i64,
    pub(super) customer_no: String,
    pub(super) session_id: String,
    pub(super) payee_id: i64,
    pub(super) ctx: RequestContext,
    pub(super) now: DateTime<FixedOffset>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum RecipientRejection {
    InvalidState,
    NotFound,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum RegisterPayeeOutcome {
    Registered(PayeeRecord),
    Rejected(RecipientRejection),
    Duplicate,
}

fn resolve(
    s: &mut Session,
    bank: &str,
    account: &str,
) -> Result<Result<String, RecipientRejection>, DbError> {
    if bank == BANK_CODE {
        let found: Option<(String, String, String)> = s.query_opt(&SELECT_INTERNAL, &[&account])?;
        Ok(match found {
            Some((_, status, subtype)) if status == "CLOSED" || subtype != "DEMAND" => {
                Err(RecipientRejection::InvalidState)
            }
            Some((name, _, _)) => Ok(name),
            None => Err(RecipientRejection::NotFound),
        })
    } else {
        let found: Option<String> = s.query_opt(&SELECT_EXTERNAL, &[&bank, &account])?;
        Ok(found.ok_or(RecipientRejection::NotFound))
    }
}

pub(crate) async fn inquire_recipient(
    db: &Db,
    stats: &RequestStats,
    bank_code: String,
    account_num: String,
) -> Result<Result<String, RecipientRejection>, DbError> {
    db.run_in(stats, move |s| resolve(s, &bank_code, &account_num))
        .await
}

pub(crate) async fn register_payee(
    db: &Db,
    stats: &RequestStats,
    command: RegisterPayeeCommand,
) -> Result<RegisterPayeeOutcome, DbError> {
    let RegisterPayeeCommand {
        customer_id,
        customer_no,
        session_id,
        bank_code,
        account_num,
        alias,
        ctx,
        now,
    } = command;
    let outcome = db
        .run_in(stats, move |s| {
            let name = match resolve(s, &bank_code, &account_num)? {
                Ok(name) => name,
                Err(rejection) => return Ok(RegisterPayeeOutcome::Rejected(rejection)),
            };
            let id = s.insert_returning_id(
                &INSERT_PAYEE,
                &[
                    &customer_id,
                    &bank_code,
                    &account_num,
                    &name,
                    &alias,
                    &now,
                    &CHANNEL,
                    &session_id,
                ],
            )?;
            let row = s.query_row(&SELECT_PAYEE, &[&id, &customer_id])?;
            outbox::record(
                s,
                &Event::for_request(&ctx, "payee.registered", now, CHANNEL, "completed")
                    .customer(customer_no.clone())
                    .session(session_id.clone())
                    .codes(codes::SUCCESS, None)
                    .payload(json!({
                        "payee_id": id.to_string(),
                        "bank_code_std": bank_code,
                        "account_num": account_num,
                    })),
            )?;
            outbox::record(
                s,
                &Event::for_request(&ctx, "request.completed", now, CHANNEL, "completed")
                    .customer(customer_no)
                    .session(session_id)
                    .codes(codes::SUCCESS, None)
                    .payload(json!({"http_status": 200})),
            )?;
            s.commit()?;
            Ok(RegisterPayeeOutcome::Registered(PayeeRecord::from_row(row)))
        })
        .await;
    match outcome {
        Err(e)
            if e.ora_code() == Some(1)
                && e.to_string().to_uppercase().contains("PAYEE_ACTIVE_UK") =>
        {
            Ok(RegisterPayeeOutcome::Duplicate)
        }
        outcome => outcome,
    }
}

pub(crate) async fn list_payees(
    db: &Db,
    stats: &RequestStats,
    customer_id: i64,
) -> Result<Vec<PayeeRecord>, DbError> {
    db.run_in(stats, move |s| {
        let rows = s.query_all(&LIST_PAYEES, &[&customer_id])?;
        Ok(rows.into_iter().map(PayeeRecord::from_row).collect())
    })
    .await
}

pub(crate) async fn delete_payee(
    db: &Db,
    stats: &RequestStats,
    command: DeletePayeeCommand,
) -> Result<bool, DbError> {
    let DeletePayeeCommand {
        customer_id,
        customer_no,
        session_id,
        payee_id,
        ctx,
        now,
    } = command;
    db.run_in(stats, move |s| {
        let row = s.query_opt(&SELECT_PAYEE, &[&payee_id, &customer_id])?;
        let Some(record) = row.map(PayeeRecord::from_row) else {
            return Ok(false);
        };
        if s.execute(&DELETE_PAYEE, &[&now, &payee_id, &customer_id])? == 0 {
            return Ok(false);
        }
        outbox::record(
            s,
            &Event::for_request(&ctx, "payee.deleted", now, CHANNEL, "completed")
                .customer(customer_no.clone())
                .session(session_id.clone())
                .codes(codes::SUCCESS, None)
                .payload(json!({
                    "payee_id": record.id.to_string(),
                    "bank_code_std": record.bank_code,
                    "account_num": record.account_num,
                })),
        )?;
        outbox::record(
            s,
            &Event::for_request(&ctx, "request.completed", now, CHANNEL, "completed")
                .customer(customer_no)
                .session(session_id)
                .codes(codes::SUCCESS, None)
                .payload(json!({"http_status": 200})),
        )?;
        s.commit()?;
        Ok(true)
    })
    .await
}
