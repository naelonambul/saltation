use crate::app::AppState;
use crate::shared::context::RequestContext;
use crate::shared::db::{DbError, Session, SqlStmt, ToSql};
use crate::shared::outbox::{self, Event};
use crate::sql_stmt;
use chrono::{DateTime, FixedOffset};
use serde_json::json;

const SELECT_EXPIRED_TOKEN: SqlStmt =
    sql_stmt!("auth.select_expired_token", "sql/select_expired_token.sql");
const LOCK_EXPIRY_TOKEN: SqlStmt = sql_stmt!("auth.lock_expiry_token", "sql/lock_expiry_token.sql");
const LOCK_EXPIRY_SESSION: SqlStmt =
    sql_stmt!("auth.lock_expiry_session", "sql/lock_expiry_session.sql");
const EXPIRE_SESSION: SqlStmt = sql_stmt!("auth.expire_session", "sql/expire_session.sql");
const SELECT_ENDED_AT: SqlStmt = sql_stmt!("auth.select_ended_at", "sql/select_ended_at.sql");

pub use bank_common::shared::auth::*;
pub(crate) fn expire_session(
    s: &mut Session,
    session_id: &str,
    cutoff: DateTime<FixedOffset>,
    event: impl FnOnce() -> Event,
) -> Result<(), DbError> {
    if s.execute(&EXPIRE_SESSION, &[&session_id, &cutoff])? == 1 {
        let ended_at = s.query_row(&SELECT_ENDED_AT, &[&session_id])?;
        outbox::record(s, &event().payload(expiry_payload(session_id, ended_at)))?;
    }
    Ok(())
}

pub(crate) fn expire_session_with_ended_at(
    s: &mut Session,
    session_id: &str,
    cutoff: DateTime<FixedOffset>,
    ended_at: DateTime<FixedOffset>,
    event: impl FnOnce() -> Event,
) -> Result<(), DbError> {
    if s.execute(&EXPIRE_SESSION, &[&session_id, &cutoff])? == 1 {
        outbox::record(s, &event().payload(expiry_payload(session_id, ended_at)))?;
    }
    Ok(())
}

fn expiry_payload(session_id: &str, ended_at: DateTime<FixedOffset>) -> serde_json::Value {
    json!({
        "session_id": session_id,
        "ended_at": ended_at.to_rfc3339(),
        "end_reason": "expired"
    })
}

fn expire_presented_token(
    s: &mut Session,
    hash: &str,
    now: DateTime<FixedOffset>,
    ctx: &RequestContext,
) -> Result<(), DbError> {
    type Candidate = (String, String, Option<String>);
    let cutoff = now - SESSION_IDLE;
    let params: &[&dyn ToSql] = &[&hash, &now, &cutoff];
    let Some((session_id, _, _)) = s.query_opt::<Candidate>(&SELECT_EXPIRED_TOKEN, params)? else {
        return Ok(());
    };
    if has_in_flight_session(&session_id) {
        return Ok(());
    }
    if s.query_opt::<String>(&LOCK_EXPIRY_TOKEN, &[&hash])?
        .is_some()
        && s.query_opt::<String>(&LOCK_EXPIRY_SESSION, &[&session_id])?
            .is_some()
        && !has_in_flight_session(&session_id)
        && let Some((locked_session_id, customer_no, device_id)) =
            s.query_opt::<Candidate>(&SELECT_EXPIRED_TOKEN, params)?
        && locked_session_id == session_id
    {
        expire_session(s, &session_id, cutoff, || {
            Event::for_request(ctx, "session.expired", now, "MOBILE", "completed")
                .customer(customer_no)
                .session(&session_id)
                .device(device_id)
        })?;
    }
    s.commit()
}

impl AuthState for AppState {
    fn auth_db(&self) -> &bank_common::shared::db::Db {
        &self.db
    }
    fn expire_presented_token(
        s: &mut Session,
        hash: &str,
        now: DateTime<FixedOffset>,
        ctx: &RequestContext,
    ) -> Result<(), DbError> {
        expire_presented_token(s, hash, now, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_payload_preserves_effective_time() {
        let expired_at = DateTime::parse_from_rfc3339("2026-11-26T12:34:56.123456+09:00").unwrap();
        let session_id = "01ARZ3NDEKTSV4RRFFQ69G5FAX";
        let payload = expiry_payload(session_id, expired_at);
        assert_eq!(payload["session_id"], session_id);
        assert_eq!(payload["ended_at"], "2026-11-26T12:34:56.123456+09:00");
        assert_eq!(payload["end_reason"], "expired");
    }
}
