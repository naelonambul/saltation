use crate::app::AppState;
use crate::core_rpc::movements::{
    self, MovementCommand, MovementError, MovementRecord, MovementResponse,
};
use crate::core_rpc::{CoreMovementRpcError, product_token};
use crate::shared::{clock::business_date, db::DbError, telemetry::RequestStats};

#[derive(Debug, Clone)]
pub enum DispatchOutcome {
    Recorded(MovementRecord),
    ClosedDayNotPosted,
}

pub fn matches_command(record: &MovementRecord, command: &MovementCommand) -> bool {
    record.kind == command.kind
        && record.amount == command.amount
        && record.reason == command.reason
        && record.source_account_no == command.source_account_no
        && record.target_account_no == command.target_account_no
        && record.product_domain == command.product_domain
        && record.product_ref == command.product_ref
        && record.idempotency_key == command.idempotency_key
}

fn token(domain: &str, caller: &str) -> Result<String, MovementError> {
    let key = std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            MovementError::Db(DbError::Config(
                "SALTATION_CORE_PRODUCT_SIGNING_KEY is required for product movements".into(),
            ))
        })?;
    Ok(product_token(&key, domain, caller))
}

pub async fn lookup(
    state: &AppState,
    stats: &RequestStats,
    request_id: &str,
    domain: &str,
    caller_id: &str,
    key: &str,
) -> Result<Option<MovementRecord>, MovementError> {
    if let Some(client) = &state.core_client {
        client
            .get_movement(
                request_id,
                stats,
                domain,
                caller_id,
                key,
                &token(domain, caller_id)?,
            )
            .await
    } else {
        let scope =
            movements::validated_scope(domain, caller_id, key).ok_or(MovementError::Invalid)?;
        movements::lookup(&state.db, stats, scope, key.to_owned()).await
    }
    .map_err(MovementError::Db)
}

fn movement_error(error: CoreMovementRpcError) -> MovementError {
    match error {
        CoreMovementRpcError::Invalid => MovementError::Invalid,
        CoreMovementRpcError::Conflict => MovementError::Conflict,
        CoreMovementRpcError::ClosedBusinessDay
        | CoreMovementRpcError::Transport(_)
        | CoreMovementRpcError::Busy => MovementError::Db(DbError::Busy),
        CoreMovementRpcError::Unauthorized => {
            MovementError::Db(DbError::Config("Core RPC unauthorized".into()))
        }
        CoreMovementRpcError::Config(msg) => MovementError::Db(DbError::Config(msg)),
    }
}

pub async fn execute(
    state: &AppState,
    stats: &RequestStats,
    command: MovementCommand,
) -> Result<MovementResponse, MovementError> {
    if let Some(client) = &state.core_client {
        client
            .post_movement_typed(
                &command.ctx.request_id,
                stats,
                &command,
                &token(&command.product_domain, &command.caller_id)?,
            )
            .await
            .map_err(movement_error)
    } else {
        movements::execute(&state.db, stats, command).await
    }
}

pub async fn execute_or_recover(
    state: &AppState,
    stats: &RequestStats,
    command: MovementCommand,
    is_retry: bool,
) -> Result<DispatchOutcome, MovementError> {
    let find = || {
        lookup(
            state,
            stats,
            &command.ctx.request_id,
            &command.product_domain,
            &command.caller_id,
            &command.idempotency_key,
        )
    };
    let dispatch = async {
        if let Some(client) = &state.core_client {
            let token = token(&command.product_domain, &command.caller_id)?;
            Ok(client
                .post_movement_typed(&command.ctx.request_id, stats, &command, &token)
                .await)
        } else if business_date(command.now)
            <= state
                .clock
                .state()
                .await
                .map_err(MovementError::Db)?
                .rolled_through
        {
            Ok(Err(CoreMovementRpcError::ClosedBusinessDay))
        } else {
            match movements::execute(&state.db, stats, command.clone()).await {
                Ok(response) => Ok(Ok(response)),
                Err(MovementError::Db(DbError::Busy)) => Ok(Err(CoreMovementRpcError::Busy)),
                Err(error) => Err(error),
            }
        }
    };
    coordinate(&command, is_retry, find, dispatch).await
}

async fn coordinate<F: Future<Output = Result<Option<MovementRecord>, MovementError>>>(
    command: &MovementCommand,
    is_retry: bool,
    find: impl Fn() -> F,
    dispatch: impl Future<
        Output = Result<Result<MovementResponse, CoreMovementRpcError>, MovementError>,
    >,
) -> Result<DispatchOutcome, MovementError> {
    let recover = || async {
        find()
            .await?
            .map(|record| {
                if matches_command(&record, command) {
                    Ok(DispatchOutcome::Recorded(record))
                } else {
                    Err(MovementError::Conflict)
                }
            })
            .transpose()
    };
    if is_retry && let Some(result) = recover().await? {
        return Ok(result);
    }
    let closed = match dispatch.await? {
        Ok(response) => return Ok(DispatchOutcome::Recorded(response.record)),
        Err(CoreMovementRpcError::ClosedBusinessDay) => true,
        Err(CoreMovementRpcError::Busy | CoreMovementRpcError::Transport(_)) => false,
        Err(error) => return Err(movement_error(error)),
    };
    match recover().await? {
        Some(result) => Ok(result),
        None if closed => Ok(DispatchOutcome::ClosedDayNotPosted),
        None => Err(MovementError::Db(DbError::Busy)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> (MovementCommand, MovementRecord) {
        let value = json!({"ctx":{"request_id":"sample","listener":"PUBLIC","human":false},"now":"2026-01-01T00:00:00+09:00","kind":"credit","amount":10,"target_account_no":"123","reason":"LOAN_DISBURSEMENT","product_domain":"loans","product_ref":"contract","idempotency_key":"key","caller_kind":"PRODUCT_SERVICE","caller_id":"Loans-1"});
        let command = serde_json::from_value(value.clone()).unwrap();
        let mut record = value;
        for k in ["ctx", "now", "caller_kind", "caller_id"] {
            record.as_object_mut().unwrap().remove(k);
        }
        record["occurred_at"] = json!("2026-01-01T00:00:00+09:00");
        record["status"] = json!("DONE");
        record["version"] = json!(1);
        record["balances_after"] = json!({});
        (command, serde_json::from_value(record).unwrap())
    }
    #[test]
    fn compares_movement_fields() {
        let (command, record) = fixture();
        assert!(matches_command(&record, &command));
        for (field, value) in [
            ("amount", json!(12)),
            ("kind", json!("debit")),
            ("source_account_no", json!("1")),
            ("target_account_no", json!("2")),
            ("product_ref", json!("other")),
            ("idempotency_key", json!("other")),
            ("product_domain", json!("other")),
            ("reason", json!("LOAN_REPAYMENT")),
        ] {
            let mut other = serde_json::to_value(&record).unwrap();
            other[field] = value;
            assert!(
                !matches_command(&serde_json::from_value(other).unwrap(), &command),
                "{field}"
            );
        }
    }
    #[tokio::test]
    async fn retry_hit_skips_dispatch() {
        let (command, mut record) = fixture();
        for matches in [true, false] {
            if !matches {
                record.amount += 1;
            }
            let result = coordinate(
                &command,
                true,
                || std::future::ready(Ok(Some(record.clone()))),
                async { panic!("unexpected post") },
            )
            .await;
            assert!(if matches {
                matches!(result,Ok(DispatchOutcome::Recorded(r)) if r==record)
            } else {
                matches!(result, Err(MovementError::Conflict))
            });
        }
    }
    #[tokio::test]
    async fn ambiguous_dispatch_checks_lookup() {
        let (command, record) = fixture();
        for hit in [true, false] {
            for error in [
                CoreMovementRpcError::Busy,
                CoreMovementRpcError::Transport("reset".into()),
            ] {
                let looked_up = std::cell::Cell::new(false);
                let result = coordinate(
                    &command,
                    false,
                    || {
                        looked_up.set(true);
                        std::future::ready(Ok(hit.then(|| record.clone())))
                    },
                    async { Ok(Err(error)) },
                )
                .await;
                assert!(looked_up.get());
                if hit {
                    assert!(
                        matches!(result, Ok(DispatchOutcome::Recorded(found)) if found == record)
                    );
                } else {
                    assert!(matches!(result, Err(MovementError::Db(DbError::Busy))));
                }
            }
        }
    }

    #[tokio::test]
    async fn lookup_miss_after_dispatch() {
        let (command, _) = fixture();
        for closed in [true, false] {
            let error = if closed {
                CoreMovementRpcError::ClosedBusinessDay
            } else {
                CoreMovementRpcError::Busy
            };
            let result = coordinate(&command, false, || std::future::ready(Ok(None)), async {
                Ok(Err(error))
            })
            .await;
            assert!(if closed {
                matches!(result, Ok(DispatchOutcome::ClosedDayNotPosted))
            } else {
                matches!(result, Err(MovementError::Db(DbError::Busy)))
            });
        }
    }
}
