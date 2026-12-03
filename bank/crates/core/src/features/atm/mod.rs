pub mod core;
use crate::{
    shared::{
        api::codes,
        auth,
        context::RequestContext,
        db::{DbError, Session, SqlStmt},
        outbox::{self, Event},
        outcome,
        telemetry::RequestStats,
    },
    sql_stmt,
};
use axum::http::StatusCode;
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::json;
pub const TERMINAL: SqlStmt = sql_stmt!("atm.terminal", "sql/terminal.sql");
const SELECT_LOCK_STATUS: SqlStmt =
    sql_stmt!("atm.select_lock_status", "sql/select_lock_status.sql");
pub const LOCK_SESSION: SqlStmt = sql_stmt!("atm.lock_session", "sql/lock_session.sql");
pub const END_SESSION: SqlStmt = sql_stmt!("atm.end_session", "sql/end_session.sql");
pub type At = DateTime<FixedOffset>;
pub type Terminal = (String, String, String, String);
pub type SessionRow = (String, String, At, Option<At>, String, String);

pub fn authenticated(s: &mut Session, terminal: &str, presented: &str) -> Result<bool, DbError> {
    use argon2::password_hash::Output;
    const CREDENTIAL: SqlStmt = sql_stmt!("atm.terminal_credential", "sql/terminal_credential.sql");
    if presented.len() != 64 {
        return Ok(false);
    }
    let stored: Option<Option<String>> = s.query_opt(&CREDENTIAL, &[&terminal])?;
    Ok(stored
        .flatten()
        .filter(|hash| hash.len() == 64)
        .is_some_and(|hash| {
            Output::new(hash.as_bytes()).unwrap() == Output::new(presented.as_bytes()).unwrap()
        }))
}

pub fn event(
    ctx: &RequestContext,
    now: At,
    terminal: &Terminal,
    account: &str,
    kind: &'static str,
) -> Event {
    Event::for_request(ctx, kind, now, "ATM", "completed")
        .account(account)
        .payload(json!({
            "terminal_id": terminal.0, "region": terminal.1, "latitude": terminal.2,
            "longitude": terminal.3, "account_no": account, "request_id": ctx.request_id
        }))
}
pub fn end_row(
    s: &mut Session,
    ctx: &RequestContext,
    now: At,
    terminal: &Terminal,
    row: &SessionRow,
    reason: &'static str,
    ended: At,
) -> Result<(), DbError> {
    if s.execute(&END_SESSION, &[&ended, &reason, &row.0])? != 1 {
        return Err(DbError::Busy);
    }
    record_end(s, ctx, now, terminal, row, reason, ended)
}
pub fn record_end(
    s: &mut Session,
    ctx: &RequestContext,
    now: At,
    terminal: &Terminal,
    row: &SessionRow,
    reason: &'static str,
    ended: At,
) -> Result<(), DbError> {
    let mut e = event(ctx, now, terminal, &row.1, "atm.session_ended").session(&row.0);
    e.payload["reason"] = reason.into();
    e.payload["session_id"] = row.0.clone().into();
    e.payload["start_request_id"] = row.4.clone().into();
    e.payload["ended_at"] = ended.to_rfc3339().into();
    outbox::record(s, &e)
}
/// End sessions that have reached their expiry by the business date cutoff.
pub struct AtmSessionExpiryJob;

impl crate::shared::rollover::RolloverJob for AtmSessionExpiryJob {
    fn name(&self) -> &'static str {
        "atm_session_expiry"
    }

    fn run<'a>(
        &'a self,
        db: &'a crate::shared::db::Db,
        _date: chrono::NaiveDate,
        at: At,
    ) -> crate::shared::rollover::JobFuture<'a> {
        Box::pin(async move {
            const CANDIDATES: SqlStmt =
                sql_stmt!("atm.expiry_candidates", "sql/expiry_candidates.sql");
            const EXPIRE: SqlStmt = sql_stmt!("atm.expire_session", "sql/expire_session.sql");
            const EXPIRY_BATCH_SIZE: usize = 200;
            let rows: Vec<(String, String, At, String, String)> =
                db.run(move |s| s.query_all(&CANDIDATES, &[&at])).await?;
            for chunk in rows.chunks(EXPIRY_BATCH_SIZE) {
                let batch = chunk.to_vec();
                db.run(move |s| {
                    let mut terminals: std::collections::HashMap<String, Terminal> =
                        std::collections::HashMap::new();
                    for (id, account, expires, start_request, terminal_id) in batch {
                        if s.execute(&EXPIRE, &[&id])? == 1 {
                            let terminal = match terminals.get(&terminal_id) {
                                Some(cached) => cached.clone(),
                                None => {
                                    let fetched: Terminal =
                                        s.query_row(&TERMINAL, &[&terminal_id])?;
                                    terminals.insert(terminal_id.clone(), fetched.clone());
                                    fetched
                                }
                            };
                            let e = Event::system("atm.session_ended", at, "completed")
                                .account(&account)
                                .session(&id)
                                .payload(json!({
                                    "terminal_id": terminal.0, "region": terminal.1,
                                    "latitude": terminal.2, "longitude": terminal.3,
                                    "account_no": account, "request_id": null,
                                    "reason": "expired", "session_id": id,
                                    "start_request_id": start_request,
                                    "ended_at": expires.to_rfc3339()
                                }));
                            outbox::record(s, &e)?;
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
