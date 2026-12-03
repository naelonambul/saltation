use crate::shared::api::ApiError;
use crate::shared::context::RequestContext;
use crate::shared::db::{Db, DbError, Session};
use crate::shared::telemetry::RequestStats;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::response::Response;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub struct ResponseMetadata {
    pub terminal_id: Option<String>,
    pub rsp_code: Option<String>,
    pub bank_rsp_code: Option<String>,
    pub account_no: Option<String>,
    pub request_type: Option<String>,
    pub replayed: Option<bool>,
}

/// Adds optional outcome fields while preserving the response's codes.
pub fn annotate(
    response: &mut Response,
    account_no: Option<String>,
    request_type: Option<String>,
    replayed: Option<bool>,
) {
    let metadata = response
        .extensions_mut()
        .get_or_insert_default::<ResponseMetadata>();
    metadata.account_no = account_no;
    metadata.request_type = request_type;
    metadata.replayed = replayed;
}

#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub terminal_id: Option<String>,
    pub account_no: Option<String>,
    pub device_id: Option<String>,
    pub customer_no: Option<String>,
    pub session_id: Option<String>,
    pub client_id: Option<String>,
}
pub type IdentitySlot = Arc<Mutex<Identity>>;

#[derive(Clone, Copy)]
pub struct Arrival(pub Instant);
impl<S: Send + Sync> FromRequestParts<S> for Arrival {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let ctx = RequestContext::from_request_parts(parts, state)
            .await
            .unwrap_or_else(|e| match e {});
        parts
            .extensions
            .get::<Self>()
            .copied()
            .ok_or_else(|| ApiError::internal(&ctx))
    }
}

const DEADLOCK_RETRIES: u64 = 2;

/// Runs one monetary attempt, retrying an `ORA-00060` deadlock up to twice.
pub async fn run_with_deadlock_retry<T, F>(
    db: &Db,
    stats: &RequestStats,
    op: F,
) -> Result<T, DbError>
where
    T: Send + 'static,
    F: FnMut(&mut Session) -> Result<T, DbError> + Clone + Send + 'static,
{
    let mut retries = 0;
    loop {
        match db.run_in(stats, op.clone()).await {
            Err(e) if e.ora_code() == Some(60) && retries < DEADLOCK_RETRIES => {
                retries += 1;
                metrics::counter!("bank_deadlock_retries_total").increment(1);
                tracing::warn!(retries, "deadlock, retrying");
                tokio::time::sleep(std::time::Duration::from_millis(10 * retries)).await;
            }
            result => return result,
        }
    }
}

/// How a duplicate-key insert resolves against the stored request.
#[derive(Debug, PartialEq, Eq)]
pub enum StoredResolution<T> {
    /// The stored request has the same hash: answer with its stored outcome.
    Replay(T),
    /// A different request owns the key or request ID: answer 409.
    Conflict,
}

/// Decides replay versus conflict for a request whose key already exists.
/// `stored` is the key's stored `(request_hash, outcome)`, if any.
pub fn resolve_stored<T>(
    claimed_elsewhere: bool,
    stored: Option<(String, T)>,
    request_hash: &str,
) -> StoredResolution<T> {
    match stored {
        Some((hash, value)) if !claimed_elsewhere && hash == request_hash => {
            StoredResolution::Replay(value)
        }
        _ => StoredResolution::Conflict,
    }
}

/// A request ID already used by another key, or by a rejection that claimed no key, takes precedence over replay.
pub fn claimed_elsewhere(
    s: &mut crate::shared::db::Session,
    id: &str,
    scope: &str,
    key: &str,
) -> Result<bool, crate::shared::db::DbError> {
    let row: Option<(Option<String>, Option<String>)> = s.query_opt(
        &crate::sql_stmt!("outcome.request_owner", "sql/request_owner.sql"),
        &[&id],
    )?;
    Ok(row.is_some_and(|(stored_scope, stored_key)| {
        stored_scope.as_deref() != Some(scope) || stored_key.as_deref() != Some(key)
    }))
}

/// Whether an ORA- code means the database is contended or out of space, so a
/// retry later may succeed: deadlock, lock wait expired, or a full tablespace
/// (outbox fullness is counted in `outbox::record`).
fn busy_code(code: Option<i32>) -> bool {
    matches!(code, Some(60 | 30006 | 1653 | 1654 | 1691))
}

/// Maps a monetary feature's database failure to its API error: contention and
/// capacity failures are `busy`, everything else is `internal`.
pub fn map_db_error(ctx: &RequestContext, feature: &'static str, error: &DbError) -> ApiError {
    tracing::warn!(request_id = %ctx.request_id, error = %error, feature, "database failure");
    if matches!(error, DbError::Busy) || busy_code(error.ora_code()) {
        ApiError::busy(ctx)
    } else {
        tracing::error!(request_id = %ctx.request_id, error = %error, feature, "database error");
        ApiError::internal(ctx)
    }
}

use crate::shared::outbox::{self, Event};
use chrono::DateTime;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::context::Listener;

    fn ctx() -> RequestContext {
        RequestContext {
            request_id: "req-1".into(),
            listener: Listener::Public,
            ip: None,
            region: None,
            device_id: None,
            human: false,
        }
    }

    #[test]
    fn busy_codes_are_contention_and_tablespace() {
        for code in [60, 30006, 1653, 1654, 1691] {
            assert!(busy_code(Some(code)), "ORA-{code}");
        }
        for code in [Some(1), Some(942), Some(2291), None] {
            assert!(!busy_code(code), "{code:?}");
        }
    }

    #[test]
    fn map_db_error_busy_pool_is_service_unavailable() {
        let e = map_db_error(&ctx(), "test", &DbError::Busy);
        assert_eq!(e.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn map_db_error_unexpected_is_internal() {
        for error in [DbError::Config("x".into()), DbError::Closed] {
            let e = map_db_error(&ctx(), "test", &error);
            assert_eq!(e.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    #[test]
    fn matching_hash_replays() {
        let r = resolve_stored(false, Some(("h".to_string(), 5)), "h");
        assert_eq!(r, StoredResolution::Replay(5));
    }

    #[test]
    fn mismatched_hash_conflicts() {
        let r = resolve_stored(false, Some(("other".to_string(), 5)), "h");
        assert_eq!(r, StoredResolution::Conflict);
    }

    #[test]
    fn missing_row_conflicts() {
        assert_eq!(
            resolve_stored::<i32>(false, None, "h"),
            StoredResolution::Conflict
        );
    }

    #[test]
    fn claimed_elsewhere_conflicts_even_with_matching_hash() {
        let r = resolve_stored(true, Some(("h".to_string(), 5)), "h");
        assert_eq!(r, StoredResolution::Conflict);
    }
}
