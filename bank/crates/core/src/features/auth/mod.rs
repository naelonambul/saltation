use crate::{
    shared::{
        auth::SESSION_IDLE,
        db::{Db, DbError, Session, SqlStmt},
        outbox::{self, Event},
        rollover::{JobFuture, RolloverJob},
    },
    sql_stmt,
};
use chrono::{DateTime, FixedOffset};
use serde_json::json;
pub struct AuthSessionExpiryJob;

impl RolloverJob for AuthSessionExpiryJob {
    fn name(&self) -> &'static str {
        "auth_session_expiry"
    }

    fn run<'a>(
        &'a self,
        db: &'a Db,
        _date: chrono::NaiveDate,
        at: DateTime<FixedOffset>,
    ) -> JobFuture<'a> {
        Box::pin(async move {
            const CANDIDATES: SqlStmt =
                sql_stmt!("auth.expiry_candidates", "sql/expiry_candidates.sql");
            const EXPIRY_BATCH_SIZE: i64 = 200;
            type Candidate = (String, String, Option<String>, DateTime<FixedOffset>);
            let cutoff = at - SESSION_IDLE;
            loop {
                let processed = db
                    .run(move |s| {
                        let rows =
                            s.query_all::<Candidate>(&CANDIDATES, &[&cutoff, &EXPIRY_BATCH_SIZE])?;
                        let count = rows.len();
                        for (session_id, customer_no, device_id, last_seen) in rows {
                            expire_session_with_ended_at(
                                s,
                                &session_id,
                                cutoff,
                                last_seen + SESSION_IDLE,
                                || {
                                    Event::system("session.expired", at, "completed")
                                        .customer(customer_no)
                                        .session(&session_id)
                                        .device(device_id)
                                },
                            )?;
                        }
                        if count > 0 {
                            s.commit()?;
                        }
                        Ok(count)
                    })
                    .await?;
                if processed < EXPIRY_BATCH_SIZE as usize {
                    return Ok(());
                }
            }
        })
    }
}

fn expire_session_with_ended_at(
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

pub fn expiry_payload(session_id: &str, ended_at: DateTime<FixedOffset>) -> serde_json::Value {
    json!({
        "session_id": session_id,
        "ended_at": ended_at.to_rfc3339(),
        "end_reason": "expired"
    })
}

const EXPIRE_SESSION: SqlStmt = sql_stmt!("auth.expire_session", "sql/expire_session.sql");
