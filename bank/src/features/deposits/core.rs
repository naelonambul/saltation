use std::sync::Arc;

use chrono::{DateTime, FixedOffset, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::shared::api::{codes, fields};
use crate::shared::auth;
use crate::shared::clock::business_date;
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session, SqlStmt};
use crate::shared::ledger::{self, Kind, Leg, Movement};
use crate::shared::outbox::{self, Event};
use crate::shared::outcome::{self, StoredResolution};
use crate::shared::rollover::{JobFuture, RolloverJob};
use crate::shared::telemetry::RequestStats;
use crate::sql_stmt;

const CANDIDATES: SqlStmt = sql_stmt!("deposits.candidates", "sql/candidates.sql");
const CLOSE_DETAIL: SqlStmt = sql_stmt!("deposits.close_detail", "sql/close_detail.sql");
const CLOSE_INFO: SqlStmt = sql_stmt!("deposits.close_info", "sql/close_info.sql");
const DETAIL: SqlStmt = sql_stmt!("deposits.detail", "sql/detail.sql");
const IDENTITY: SqlStmt = sql_stmt!("deposits.identity", "sql/identity.sql");
const FINISH_REQUEST: SqlStmt = sql_stmt!("deposits.finish_request", "sql/finish_request.sql");
const INSERT_ACCOUNT: SqlStmt = sql_stmt!("deposits.insert_account", "sql/insert_account.sql");
const INSERT_DETAIL: SqlStmt = sql_stmt!("deposits.insert_detail", "sql/insert_detail.sql");
const INSERT_HISTORY: SqlStmt = sql_stmt!("deposits.insert_history", "sql/insert_history.sql");
const INSERT_FINTECH: SqlStmt = sql_stmt!("deposits.insert_fintech", "sql/insert_fintech.sql");
const INSERT_REQUEST: SqlStmt = sql_stmt!("deposits.insert_request", "sql/insert_request.sql");
const NUMBER: SqlStmt = sql_stmt!("deposits.number", "sql/number.sql");
const PAYER: SqlStmt = sql_stmt!("deposits.payer", "sql/payer.sql");
const PRODUCTS: SqlStmt = sql_stmt!("deposits.products", "sql/products.sql");
const SELECT_STORED: SqlStmt = sql_stmt!("deposits.select_stored", "sql/select_stored.sql");
const TERMS: SqlStmt = sql_stmt!("deposits.terms", "sql/terms.sql");

pub(super) const ENDPOINT: &str = "/v2.0/ext/deposits";

#[derive(Serialize, Deserialize)]
pub(crate) struct Plan {
    pub(super) ctx: RequestContext,
    pub(super) now: DateTime<FixedOffset>,
    pub(super) customer: i64,
    pub(super) customer_no: String,
    pub(super) session: String,
    pub(super) key: String,
    pub(super) hash: String,
    pub(super) operation: Operation,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Operation {
    Open {
        fin: String,
        terms: i64,
        amount: i64,
    },
    Close {
        id: i64,
    },
}

impl Plan {
    pub(super) fn request_type(&self) -> &'static str {
        match self.operation {
            Operation::Open { .. } => "TERM_OPEN",
            Operation::Close { .. } => "TERM_CLOSE",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DepositDetail {
    pub(super) id: i64,
    pub(super) fintech_use_num: String,
    pub(super) account_no: String,
    pub(super) product_name: String,
    pub(super) principal: i64,
    pub(super) balance: i64,
    pub(super) opened_date: String,
    pub(super) maturity_date: String,
    pub(super) status: String,
    pub(super) linked_fintech_use_num: String,
    pub(super) close_type: Option<String>,
    pub(super) closed_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum DepositRejectionReason {
    OpeningTargetMissing,
    DepositMissing,
    IneligibleFundingAccount,
    OpeningAmountOutOfRange,
    InsufficientFunds,
    DepositClosed,
    EarlyCloseUnavailable,
    LinkedAccountClosed,
}

impl DepositRejectionReason {
    fn rsp_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::DepositMissing => codes::NOT_FOUND,
            _ => codes::BANK_REJECTED,
        }
    }

    fn bank_code(&self) -> &'static str {
        match self {
            Self::OpeningTargetMissing | Self::DepositMissing => "404",
            Self::InsufficientFunds => "405",
            Self::IneligibleFundingAccount | Self::DepositClosed | Self::LinkedAccountClosed => {
                "403"
            }
            Self::OpeningAmountOutOfRange | Self::EarlyCloseUnavailable => "407",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum DepositStoredOutcome {
    Completed {
        detail: Box<DepositDetail>,
        occurred_at: DateTime<FixedOffset>,
    },
    Rejected {
        account_no: Option<String>,
        reason: DepositRejectionReason,
        occurred_at: DateTime<FixedOffset>,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Attempt {
    Done(DepositStoredOutcome),
    Replayed(DepositStoredOutcome),
    Conflict,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    pub(super) term_account_no: String,
    pub(super) linked_account_no: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProductCatalogItem {
    pub(super) product_id: i64,
    pub(super) product_type: String,
    pub(super) product_name: String,
    pub(super) terms_id: i64,
    pub(super) term_months: Option<i64>,
    pub(super) min_amount: i64,
    pub(super) max_amount: i64,
    pub(super) early_close: String,
}

pub(crate) async fn read_identity(
    db: &Db,
    stats: &RequestStats,
    deposit_id: i64,
    customer: i64,
) -> Result<Option<Identity>, DbError> {
    db.run_in(stats, move |s| {
        let row: Option<(String, String)> = s.query_opt(&IDENTITY, &[&deposit_id, &customer])?;
        Ok(row.map(|(term_account_no, linked_account_no)| Identity {
            term_account_no,
            linked_account_no,
        }))
    })
    .await
}

type ProductRow = (i64, String, String, i64, Option<i64>, i64, i64, String);

pub(crate) async fn read_products(
    db: &Db,
    stats: &RequestStats,
) -> Result<Vec<ProductCatalogItem>, DbError> {
    db.run_in(stats, |s| {
        let rows: Vec<ProductRow> = s.query_all(&PRODUCTS, &[])?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    product_id,
                    product_type,
                    product_name,
                    terms_id,
                    term_months,
                    min_amount,
                    max_amount,
                    early_close,
                )| ProductCatalogItem {
                    product_id,
                    product_type,
                    product_name,
                    terms_id,
                    term_months,
                    min_amount,
                    max_amount,
                    early_close,
                },
            )
            .collect())
    })
    .await
}

pub(crate) async fn read_detail(
    db: &Db,
    stats: &RequestStats,
    id: i64,
    customer: i64,
) -> Result<Option<DepositDetail>, DbError> {
    db.run_in(stats, move |s| detail(s, id, customer)).await
}

pub(crate) async fn execute(db: &Db, stats: &RequestStats, plan: Plan) -> Result<Attempt, DbError> {
    let plan = Arc::new(plan);
    outcome::run_with_deadlock_retry(db, stats, move |s| attempt(s, &plan)).await
}

type DetailRow = (
    i64,
    String,
    String,
    String,
    i64,
    i64,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

fn detail(s: &mut Session, id: i64, customer: i64) -> Result<Option<DepositDetail>, DbError> {
    let row: Option<DetailRow> = s.query_opt(&DETAIL, &[&id, &customer])?;
    Ok(row.map(
        |(
            id,
            fintech_use_num,
            account_no,
            product_name,
            principal,
            balance,
            opened_date,
            maturity_date,
            status,
            linked_fintech_use_num,
            close_type,
            closed_date,
        )| DepositDetail {
            id,
            fintech_use_num,
            account_no,
            product_name,
            principal,
            balance,
            opened_date,
            maturity_date,
            status,
            linked_fintech_use_num,
            close_type,
            closed_date,
        },
    ))
}

fn finish(
    s: &mut Session,
    p: &Plan,
    stored_outcome: DepositStoredOutcome,
) -> Result<Attempt, DbError> {
    let (status, event_status, code, bank_code, http_status, account_no) = match &stored_outcome {
        DepositStoredOutcome::Completed { detail, .. } => (
            "DONE",
            "completed",
            codes::SUCCESS,
            Some("000"),
            200,
            Some(detail.account_no.as_str()),
        ),
        DepositStoredOutcome::Rejected {
            account_no, reason, ..
        } => (
            "REJECTED",
            "rejected",
            reason.rsp_code(),
            Some(reason.bank_code()),
            if reason.rsp_code() == codes::NOT_FOUND {
                404
            } else {
                422
            },
            account_no.as_deref(),
        ),
    };
    let stored = serde_json::to_string(&stored_outcome)
        .map_err(|e| DbError::Config(format!("cannot encode deposit outcome: {e}")))?;
    s.execute(
        &FINISH_REQUEST,
        &[&status, &code, &bank_code, &stored, &p.ctx.request_id],
    )?;
    let endpoint = match p.operation {
        Operation::Open { .. } => ENDPOINT.to_owned(),
        Operation::Close { id } => format!("{ENDPOINT}/{id}/close"),
    };
    let mut event = Event::for_request(&p.ctx, "request.completed", p.now, "MOBILE", event_status)
        .customer(p.customer_no.clone())
        .session(p.session.clone())
        .codes(code, bank_code)
        .payload(json!({
            "endpoint": endpoint,
            "request_type": p.request_type(),
            "http_status": http_status
        }));
    event.account_no = account_no.map(str::to_owned);
    outbox::record(s, &event)?;
    s.commit()?;
    Ok(Attempt::Done(stored_outcome))
}

fn reject(
    s: &mut Session,
    p: &Plan,
    reason: DepositRejectionReason,
    account_no: Option<String>,
) -> Result<Attempt, DbError> {
    finish(
        s,
        p,
        DepositStoredOutcome::Rejected {
            account_no,
            reason,
            occurred_at: p.now,
        },
    )
}

fn replay(response_json: Option<&str>) -> Result<Attempt, DbError> {
    let stored = response_json.ok_or_else(|| DbError::Config("missing deposit outcome".into()))?;
    serde_json::from_str(stored)
        .map(Attempt::Replayed)
        .map_err(|e| DbError::Config(format!("cannot decode deposit outcome: {e}")))
}

fn leg(id: i64, amount: i64, initiated: bool, other: &str, name: &str) -> Leg {
    Leg {
        account_id: id,
        amount,
        customer_initiated: initiated,
        inout_type: if amount < 0 { "출금" } else { "입금" },
        tran_type: "대체",
        print_content: None,
        counterparty_bank_code: Some(fields::BANK_CODE.into()),
        counterparty_account_no: Some(other.into()),
        counterparty_name: Some(name.into()),
        transfer_out: 0,
    }
}

fn attempt(s: &mut Session, p: &Plan) -> Result<Attempt, DbError> {
    let scope = format!("C:{}", p.customer);
    if let Err(e) = s.execute(
        &INSERT_REQUEST,
        &[
            &p.ctx.request_id,
            &p.request_type(),
            &p.ctx.listener.as_str(),
            &scope,
            &p.key,
            &p.hash,
            &p.key,
            &p.session,
            &p.ctx.device_id,
            &p.ctx.ip,
            &p.ctx.region,
            &p.now,
        ],
    ) {
        if e.ora_code() == Some(1) {
            s.rollback()?;
            let stored: Option<(String, String, String, Option<String>)> =
                s.query_opt(&SELECT_STORED, &[&scope, &p.key])?;
            let claimed = outcome::claimed_elsewhere(s, &p.ctx.request_id, &scope, &p.key)?;
            let stored = stored.map(|(hash, _, _, response_json)| (hash, response_json));
            return match outcome::resolve_stored(claimed, stored, &p.hash) {
                StoredResolution::Replay(stored) => replay(stored.as_deref()),
                StoredResolution::Conflict => {
                    outcome::conflict(
                        s,
                        &p.ctx,
                        p.now,
                        p.request_type(),
                        "MOBILE",
                        &p.key,
                        (Some(&p.customer_no), Some(&p.session)),
                        None,
                    )?;
                    Ok(Attempt::Conflict)
                }
            };
        }
        return Err(e);
    }
    let id = match &p.operation {
        Operation::Open { fin, terms, amount } => {
            let payer: Option<(i64, String, String)> = s.query_opt(&PAYER, &[fin, &p.customer])?;
            let conditions: Option<(i64, i64, i64)> = s.query_opt(&TERMS, &[terms])?;
            let account_no = payer.as_ref().map(|r| r.2.clone());
            let (Some((payer, name, _)), Some((months, min, max))) = (payer, conditions) else {
                return reject(
                    s,
                    p,
                    DepositRejectionReason::OpeningTargetMissing,
                    account_no,
                );
            };
            let payer_locks = ledger::lock_accounts(s, &[payer])?;
            let from = payer_locks.get(payer).expect("locked payer");
            if from.subtype != "DEMAND" || from.status == "CLOSED" {
                return reject(
                    s,
                    p,
                    DepositRejectionReason::IneligibleFundingAccount,
                    account_no,
                );
            }
            let rejection = if !(min..=max).contains(amount) {
                Some(DepositRejectionReason::OpeningAmountOutOfRange)
            } else if from.balance < *amount {
                Some(DepositRejectionReason::InsufficientFunds)
            } else {
                None
            };
            if let Some(reason) = rejection {
                return reject(s, p, reason, account_no);
            }
            let placeholder = format!("X{}", &ulid::Ulid::new().to_string()[11..]);
            let id = s.insert_returning_id(
                &INSERT_ACCOUNT,
                &[&placeholder, &p.customer, terms, &p.now],
            )?;
            let number = format!("20{id:012}");
            s.execute(&NUMBER, &[&number, &id])?;
            s.execute(&INSERT_HISTORY, &[&id, &p.now])?;
            let fin = format!("{}{id:021}", fields::BANK_CODE);
            s.execute(
                &INSERT_FINTECH,
                &[&fin, &id, &auth::user_seq_no(p.customer)],
            )?;
            let maturity = business_date(p.now)
                .checked_add_months(Months::new(months as u32))
                .ok_or_else(|| DbError::Config("invalid maturity".into()))?;
            s.execute(&INSERT_DETAIL, &[&id, &payer, amount, &maturity])?;
            let mut locks = ledger::lock_accounts(s, &[payer, id])?;
            ledger::post(
                s,
                &mut locks,
                &Movement {
                    terminal_id: None,
                    kind: Kind::TermOpen,
                    payee_registered: None,
                    request_id: Some(&p.ctx.request_id),
                    ctx: Some(&p.ctx),
                    bank_tran_id: Some(&p.key),
                    amount: *amount,
                    channel: "MOBILE",
                    occurred_at: p.now,
                    legs: vec![
                        leg(payer, -*amount, true, &number, &name),
                        leg(id, *amount, false, &from.account_no, &name),
                    ],
                },
            )
            .map_err(outcome::ledger_error)?;
            id
        }
        Operation::Close { id } => {
            let info: Option<(i64, i64, String, String)> =
                s.query_opt(&CLOSE_INFO, &[id, &p.customer])?;
            let Some((linked, principal, early, name)) = info else {
                return reject(s, p, DepositRejectionReason::DepositMissing, None);
            };
            let mut locks = ledger::lock_accounts(s, &[*id, linked])?;
            let account_no = Some(locks.get(*id).expect("term").account_no.clone());
            if locks.get(*id).expect("term").status == "CLOSED" {
                return reject(s, p, DepositRejectionReason::DepositClosed, account_no);
            }
            if early != "Y" {
                return reject(
                    s,
                    p,
                    DepositRejectionReason::EarlyCloseUnavailable,
                    account_no,
                );
            }
            if locks.get(linked).expect("linked").status == "CLOSED" {
                return reject(
                    s,
                    p,
                    DepositRejectionReason::LinkedAccountClosed,
                    account_no,
                );
            }
            let term_no = locks.get(*id).expect("term").account_no.clone();
            let linked_no = locks.get(linked).expect("linked").account_no.clone();
            ledger::post(
                s,
                &mut locks,
                &Movement {
                    terminal_id: None,
                    kind: Kind::TermClose,
                    payee_registered: None,
                    request_id: Some(&p.ctx.request_id),
                    ctx: Some(&p.ctx),
                    bank_tran_id: Some(&p.key),
                    amount: principal,
                    channel: "MOBILE",
                    occurred_at: p.now,
                    legs: vec![
                        leg(*id, -principal, false, &linked_no, &name),
                        leg(linked, principal, true, &term_no, &name),
                    ],
                },
            )
            .map_err(outcome::ledger_error)?;
            ledger::set_status(
                s,
                &mut locks,
                *id,
                "CLOSED",
                "early_close",
                p.now,
                Some(&p.ctx),
                "MOBILE",
            )
            .map_err(outcome::ledger_error)?;
            s.execute(&CLOSE_DETAIL, &[&p.now, &"EARLY", id])?;
            *id
        }
    };
    let detail =
        detail(s, id, p.customer)?.ok_or_else(|| DbError::Config("new deposit missing".into()))?;
    finish(
        s,
        p,
        DepositStoredOutcome::Completed {
            detail: Box::new(detail),
            occurred_at: p.now,
        },
    )
}

const MATURITY_BATCH_SIZE: usize = 100;

pub struct MaturityJob;
impl RolloverJob for MaturityJob {
    fn name(&self) -> &'static str {
        "maturity"
    }
    fn run<'a>(&'a self, db: &'a Db, date: NaiveDate, at: DateTime<FixedOffset>) -> JobFuture<'a> {
        Box::pin(async move {
            let rows: Vec<(i64, i64, i64, String)> =
                db.run(move |s| s.query_all(&CANDIDATES, &[&date])).await?;
            for chunk in rows.chunks(MATURITY_BATCH_SIZE) {
                let batch = chunk.to_vec();
                db.run(move |s| {
                    for (id, linked, principal, name) in batch {
                        let mut locks = ledger::lock_accounts(s, &[id, linked])?;
                        if locks.get(id).expect("term").status != "CLOSED" {
                            let term_no = locks.get(id).expect("term").account_no.clone();
                            let linked_no = locks.get(linked).expect("linked").account_no.clone();
                            ledger::post(
                                s,
                                &mut locks,
                                &Movement {
                                    terminal_id: None,
                                    kind: Kind::TermClose,
                                    payee_registered: None,
                                    request_id: None,
                                    ctx: None,
                                    bank_tran_id: None,
                                    amount: principal,
                                    channel: "SYSTEM",
                                    occurred_at: at,
                                    legs: vec![
                                        leg(id, -principal, false, &linked_no, &name),
                                        leg(linked, principal, false, &term_no, &name),
                                    ],
                                },
                            )
                            .map_err(outcome::ledger_error)?;
                            ledger::set_status(
                                s, &mut locks, id, "CLOSED", "maturity", at, None, "SYSTEM",
                            )
                            .map_err(outcome::ledger_error)?;
                            s.execute(&CLOSE_DETAIL, &[&at, &"MATURITY", &id])?;
                        }
                    }
                    s.commit()
                })
                .await?;
            }
            Ok(())
        })
    }
}
