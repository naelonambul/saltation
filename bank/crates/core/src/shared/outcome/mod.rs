use crate::shared::context::RequestContext;
use crate::shared::db::DbError;
use crate::shared::ledger::LedgerError;
use crate::shared::outbox::{self, Event};
pub use bank_common::shared::outcome::*;
use chrono::{DateTime, FixedOffset};
/// Unwraps a ledger failure into the database error its caller returns.
pub fn ledger_error(error: LedgerError) -> DbError {
    match error {
        LedgerError::Db(e) => e,
        e => DbError::Config(e.to_string()),
    }
}

/// Records an unclaimed rejection in the caller's transaction. The event supplies
/// the response codes, request type, identity and business time.
pub fn reject_attempt(
    session: &mut crate::shared::db::Session,
    ctx: &RequestContext,
    event: &Event,
    bank_tran_id: Option<&str>,
    terminal_id: Option<&str>,
) -> Result<(String, bool), crate::shared::db::DbError> {
    use crate::shared::db::{DbError, SqlStmt};
    const INSERT: SqlStmt = crate::sql_stmt!("outcome.insert_rejected", "sql/insert_rejected.sql");
    let at = DateTime::parse_from_rfc3339(&event.occurred_at)
        .map_err(|e| DbError::Config(format!("attempt time: {e}")))?;
    let kind = event.payload["request_type"]
        .as_str()
        .ok_or_else(|| DbError::Config("rejected attempt needs request_type".into()))?;
    let mut device_id = ctx.device_id.clone().or_else(|| event.device_id.clone());
    if device_id.is_none()
        && let Some(id) = &event.session_id
    {
        device_id = outbox::session_device(session, id)?;
    }
    let insert = |s: &mut crate::shared::db::Session, id: &str, reused: Option<&str>| {
        s.execute(
            &INSERT,
            &[
                &id,
                &reused,
                &kind,
                &event.channel,
                &ctx.listener.as_str(),
                &event.rsp_code,
                &event.bank_rsp_code,
                &bank_tran_id,
                &event.session_id,
                &device_id,
                &ctx.ip,
                &ctx.region,
                &at,
                &terminal_id,
            ],
        )
    };
    match insert(session, &ctx.request_id, None) {
        Ok(_) => Ok((ctx.request_id.clone(), false)),
        Err(e) if e.ora_code() == Some(1) => {
            let id = ulid::Ulid::new().to_string();
            insert(session, &id, Some(&ctx.request_id))?;
            Ok((id, true))
        }
        Err(e) => Err(e),
    }
}

/// Persists a conflict and its completion atomically, without claiming the key.
#[allow(clippy::too_many_arguments)]
pub fn conflict(
    session: &mut crate::shared::db::Session,
    ctx: &RequestContext,
    now: DateTime<FixedOffset>,
    kind: &'static str,
    channel: &'static str,
    key: &str,
    identity: (Option<&str>, Option<&str>),
    terminal_id: Option<&str>,
) -> Result<(), crate::shared::db::DbError> {
    let mut event = Event::for_request(ctx, "request.completed", now, channel, "rejected")
        .codes("A0007", None)
        .payload(serde_json::json!({"http_status": 409, "request_type": kind}));
    event.customer_no = identity.0.map(str::to_owned);
    event.session_id = identity.1.map(str::to_owned);
    // Card keys are up to 40 bytes and are not Open Banking transaction IDs.
    let bank_tran_id = (channel != "CARD").then_some(key);
    let (id, reused) = reject_attempt(session, ctx, &event, bank_tran_id, terminal_id)?;
    if reused {
        event.payload["attempt_id"] = id.into();
    }
    outbox::record(session, &event)?;
    session.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ledger_error_unwraps_db_and_wraps_the_rest() {
        assert!(matches!(
            ledger_error(LedgerError::Db(DbError::Busy)),
            DbError::Busy
        ));
        assert!(matches!(
            ledger_error(LedgerError::Negative(7)),
            DbError::Config(m) if m.contains('7')
        ));
    }
}
