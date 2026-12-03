use crate::{
    shared::{
        context::RequestContext,
        db::{DbError, Session, SqlStmt},
        outbox::{self, Event},
    },
    sql_stmt,
};
use chrono::{DateTime, FixedOffset};
use serde_json::json;
pub const TERMINAL: SqlStmt = sql_stmt!("atm.terminal", "sql/terminal.sql");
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
