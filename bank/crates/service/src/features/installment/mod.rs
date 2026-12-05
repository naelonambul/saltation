use crate::shared::{
    api::{self, ApiError, Path, fields::BANK_CODE},
    auth::{AuthCustomer, hex},
    context::{BusinessTime, RequestContext},
    db::SqlStmt,
    outcome,
    product_movement::{self, DispatchOutcome},
    telemetry::RequestStats,
};
use crate::{app::AppState, core_rpc::movements::*, sql_stmt};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use chrono::{DateTime, FixedOffset, Months, NaiveDate};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const OWNER: SqlStmt = sql_stmt!("installment.owner", "sql/owner.sql");
const ACCOUNT: SqlStmt = sql_stmt!("installment.account", "sql/account.sql");
const OPEN_REQUEST: SqlStmt = sql_stmt!("installment.open_request", "sql/open_request.sql");
const REJECT_OPEN: SqlStmt = sql_stmt!("installment.reject_open", "sql/reject_open.sql");
const EXISTING: SqlStmt = sql_stmt!("installment.existing", "sql/existing.sql");
const CREATE_CONTRACT: SqlStmt =
    sql_stmt!("installment.create_contract", "sql/create_contract.sql");
const ACTIVATE: SqlStmt = sql_stmt!("installment.activate", "sql/activate.sql");
const SCHEDULE: SqlStmt = sql_stmt!("installment.schedule", "sql/schedule.sql");
const CONTRACTS: SqlStmt = sql_stmt!("installment.contracts", "sql/contracts.sql");
const DETAIL: SqlStmt = sql_stmt!("installment.detail", "sql/detail.sql");
const ROWS: SqlStmt = sql_stmt!("installment.rows", "sql/rows.sql");
const LOCK_CONTRACT: SqlStmt = sql_stmt!("installment.lock_contract", "sql/lock_contract.sql");
const REPAYMENT: SqlStmt = sql_stmt!("installment.repayment", "sql/repayment.sql");
const PENDING: SqlStmt = sql_stmt!("installment.pending", "sql/pending.sql");
const RESERVE: SqlStmt = sql_stmt!("installment.reserve", "sql/reserve.sql");
const FINISH: SqlStmt = sql_stmt!("installment.finish", "sql/finish.sql");
const CANCEL: SqlStmt = sql_stmt!("installment.cancel", "sql/cancel.sql");
const UNPAID: SqlStmt = sql_stmt!("installment.unpaid", "sql/unpaid.sql");
const PAY: SqlStmt = sql_stmt!("installment.pay", "sql/pay.sql");
const BALANCE: SqlStmt = sql_stmt!("installment.balance", "sql/balance.sql");
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/installment/v1/contracts", get(list).post(open))
        .route("/installment/v1/contracts/{contract_no}", get(detail))
        .route("/installment/v1/contracts/{contract_no}/repay", post(repay))
}
type Reply = Result<Response, ApiError>;
fn error(ctx: &RequestContext, status: StatusCode) -> ApiError {
    ApiError::new(
        ctx,
        status,
        match status {
            StatusCode::FORBIDDEN => "O0003",
            StatusCode::NOT_FOUND => api::codes::NOT_FOUND,
            _ => api::codes::INVALID_PARAMETER,
        },
        status.as_str(),
    )
}
fn scope(ctx: &RequestContext, who: &AuthCustomer, name: &str) -> Result<(), ApiError> {
    if who.has_scope(name) {
        Ok(())
    } else {
        Err(error(ctx, StatusCode::FORBIDDEN))
    }
}
fn key(customer: i64, contract: Option<i64>, client: &str) -> String {
    let tuple = match contract {
        Some(id) => json!(["installment", "repay", customer, id, client]),
        None => json!(["installment", "open", customer, client]),
    };
    hex(&Sha256::digest(tuple.to_string().as_bytes()))
}
fn valid_key(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| (32..=126).contains(&b))
}
fn build_schedule(date: NaiveDate, principal: i64, count: i64) -> Vec<(i64, NaiveDate, i64)> {
    (1..=count)
        .map(|n| {
            (
                n,
                date + Months::new(n as u32),
                principal / count + if n == count { principal % count } else { 0 },
            )
        })
        .collect()
}
fn allocate_repayment(rows: Vec<(i64, i64)>, mut amount: i64) -> Vec<(i64, i64)> {
    let mut paid = Vec::new();
    for (n, left) in rows {
        if amount == 0 {
            break;
        }
        let x = amount.min(left);
        paid.push((n, x));
        amount -= x;
    }
    paid
}
type Contract = (String, String, i64, i64, i64, String);
fn contract((no, account, principal, remaining, count, status): Contract) -> Value {
    json!({"institution_code":BANK_CODE,"contract_no":no,"linked_account_no":account,"principal":principal,"remaining_principal":remaining,"installment_count":count,"status":status})
}
async fn list(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Reply {
    scope(&ctx, &who, "inquiry")?;
    let rows = state
        .db
        .run_in(&stats, move |s| {
            s.query_all(&CONTRACTS, &[&who.customer_id])
        })
        .await
        .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
    Ok(api::ok(
        &ctx,
        json!({"contracts":rows.into_iter().map(contract).collect::<Vec<_>>()}),
    ))
}
async fn detail(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
) -> Reply {
    scope(&ctx, &who, "inquiry")?;
    let result=state.db.run_in(&stats,move|s|{let Some(row)=s.query_opt(&DETAIL,&[&who.customer_id,&no])? else{return Ok(None)};let schedules:Vec<(i64,NaiveDate,i64,i64,String)>=s.query_all(&ROWS,&[&who.customer_id,&no])?;let mut body=contract(row);body["schedules"]=json!(schedules.into_iter().map(|(n,d,a,p,status)|json!({"installment_no":n,"due_date":d,"scheduled_amt":a,"paid_amt":p,"status":status})).collect::<Vec<_>>());Ok(Some(body))}).await.map_err(|e|outcome::map_db_error(&ctx,"installment",&e))?;
    Ok(api::ok(
        &ctx,
        result.ok_or_else(|| error(&ctx, StatusCode::NOT_FOUND))?,
    ))
}
#[derive(Deserialize)]
struct Open {
    idempotency_key: String,
    linked_account_no: String,
    principal: i64,
    installment_count: i64,
}
#[derive(Deserialize)]
struct Repay {
    idempotency_key: String,
    amount: i64,
}
fn movement_error(ctx: &RequestContext, e: MovementError) -> ApiError {
    match e {
        MovementError::Db(e) => outcome::map_db_error(ctx, "installment", &e),
        MovementError::Conflict => error(ctx, StatusCode::CONFLICT),
        MovementError::Invalid => error(ctx, StatusCode::BAD_REQUEST),
    }
}
async fn open(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Json(req): Json<Open>,
) -> Reply {
    scope(&ctx, &who, "transfer")?;
    let Open {
        idempotency_key: client,
        linked_account_no: account,
        principal,
        installment_count: count,
    } = req;
    if !valid_key(&client)
        || !(1..=16).contains(&account.len())
        || !account.bytes().all(|b| b.is_ascii_digit())
        || !(2..=60).contains(&count)
        || !(count..=50_000_000).contains(&principal)
    {
        return Err(error(&ctx, StatusCode::BAD_REQUEST));
    }
    let customer = who.customer_id;
    let digest = key(customer, None, &client);
    let no = format!("INS{}", &digest[..16]);
    let number = no.clone();
    let target = account.clone();
    let saved_key = client.clone();
    let (account_id, existing_transfer, is_retry, decided) = state
        .db
        .run_in(&stats, move |s| {
            let _: i64 = s.query_row(&OWNER, &[&customer])?;
            if let Some((a, p, c, t, decided_at, rejected)) =
                s.query_opt::<(
                    String,
                    i64,
                    i64,
                    Option<i64>,
                    Option<DateTime<FixedOffset>>,
                    i64,
                )>(&EXISTING, &[&customer, &saved_key])?
            {
                if (a.as_str(), p, c) != (target.as_str(), principal, count) || rejected != 0 {
                    return Ok(Err(StatusCode::CONFLICT));
                }
                let Some(id) = s.query_opt::<i64>(&ACCOUNT, &[&customer, &target, &1_i64])? else {
                    return Ok(Err(StatusCode::NOT_FOUND));
                };
                return Ok(Ok((id, t, true, decided_at)));
            }
            let Some(id) = s.query_opt::<i64>(&ACCOUNT, &[&customer, &target, &0_i64])? else {
                return Ok(Err(StatusCode::NOT_FOUND));
            };
            s.execute(
                &OPEN_REQUEST,
                &[&customer, &saved_key, &target, &principal, &count, &now],
            )?;
            s.commit()?;
            Ok(Ok((id, None, false, Some(now))))
        })
        .await
        .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?
        .map_err(|s| error(&ctx, s))?;
    if existing_transfer.is_none() {
        let command = MovementCommand {
            ctx: ctx.clone(),
            now,
            kind: MovementKind::Credit,
            amount: principal,
            source_account_no: None,
            target_account_no: Some(account.clone()),
            reason: MovementReason::LoanDisbursement,
            product_domain: "installment".into(),
            product_ref: no.clone(),
            idempotency_key: digest,
            caller_kind: CallerKind::ProductService,
            caller_id: "installment-service".into(),
            print_content: None,
        };
        let outcome = if let Some(decided) = decided {
            product_movement::execute_or_recover(
                &state,
                &stats,
                MovementCommand {
                    now: decided,
                    ..command
                },
                is_retry,
            )
            .await
        } else {
            match product_movement::lookup(
                &state,
                &stats,
                &ctx.request_id,
                "installment",
                "installment-service",
                &command.idempotency_key,
            )
            .await
            {
                Ok(Some(record)) if product_movement::matches_command(&record, &command) => {
                    Ok(DispatchOutcome::Recorded(record))
                }
                Ok(Some(_)) => Err(MovementError::Conflict),
                Ok(None) => Ok(DispatchOutcome::ClosedDayNotPosted),
                Err(e) => Err(e),
            }
        }
        .map_err(|e| movement_error(&ctx, e))?;
        let posted = match outcome {
            DispatchOutcome::Recorded(record) => {
                record.transfer_id.map(|id| (id, record.occurred_at))
            }
            DispatchOutcome::ClosedDayNotPosted => None,
        };
        let Some((transfer, occurred_at)) = posted else {
            state
                .db
                .run_in(&stats, move |s| {
                    s.execute(&REJECT_OPEN, &[&customer, &client])?;
                    s.commit()
                })
                .await
                .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
            return Err(error(&ctx, StatusCode::CONFLICT));
        };
        state
            .db
            .run_in(&stats, move |s| {
                let _: i64 = s.query_row(&OWNER, &[&customer])?;
                if s.query_opt::<i64>(&ACTIVATE, &[&customer, &client])?
                    .is_none()
                {
                    s.execute(
                        &CREATE_CONTRACT,
                        &[
                            &number,
                            &customer,
                            &account_id,
                            &account,
                            &principal,
                            &principal,
                            &count,
                            &client,
                            &occurred_at,
                            &transfer,
                        ],
                    )?;
                    let id: i64 = s.query_row(&ACTIVATE, &[&customer, &client])?;
                    for (n, date, amt) in build_schedule(occurred_at.date_naive(), principal, count)
                    {
                        s.execute(&SCHEDULE, &[&id, &n, &date, &amt])?;
                    }
                }
                s.commit()
            })
            .await
            .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
    }
    Ok(api::ok(
        &ctx,
        json!({"contract_no":no,"institution_code":BANK_CODE}),
    ))
}
async fn repay(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
    Json(req): Json<Repay>,
) -> Reply {
    scope(&ctx, &who, "transfer")?;
    let customer = who.customer_id;
    let Repay {
        idempotency_key: client,
        amount,
    } = req;
    if !valid_key(&client) || amount < 1 {
        return Err(error(&ctx, StatusCode::BAD_REQUEST));
    }
    let number = no.clone();
    let saved_key = client.clone();
    let (id, account, mut transfer, is_retry, decided) = state
        .db
        .run_in(&stats, move |s| {
            let Some((id, account, remaining)) =
                s.query_opt::<(i64, String, i64)>(&LOCK_CONTRACT, &[&customer, &number])?
            else {
                return Ok(Err(StatusCode::NOT_FOUND));
            };
            if let Some((saved, t, rejected, repaid_at)) =
                s.query_opt::<(i64, Option<i64>, i64, DateTime<FixedOffset>)>(
                    &REPAYMENT,
                    &[&id, &saved_key],
                )?
            {
                return Ok(if saved == amount && rejected == 0 {
                    Ok((id, account, t, t.is_none(), repaid_at))
                } else {
                    Err(StatusCode::CONFLICT)
                });
            }
            if amount > remaining {
                return Ok(Err(StatusCode::BAD_REQUEST));
            }
            if s.query_row::<i64>(&PENDING, &[&id])? > 0 {
                return Ok(Err(StatusCode::CONFLICT));
            }
            s.execute(&RESERVE, &[&id, &customer, &saved_key, &amount, &now])?;
            s.commit()?;
            Ok(Ok((id, account, None, false, now)))
        })
        .await
        .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?
        .map_err(|s| error(&ctx, s))?;
    if transfer.is_none() {
        let command = MovementCommand {
            ctx: ctx.clone(),
            now: decided,
            kind: MovementKind::Debit,
            amount,
            source_account_no: Some(account),
            target_account_no: None,
            reason: MovementReason::LoanRepayment,
            product_domain: "installment".into(),
            product_ref: no.clone(),
            idempotency_key: key(customer, Some(id), &client),
            caller_kind: CallerKind::ProductService,
            caller_id: "installment-service".into(),
            print_content: None,
        };
        let posted = match product_movement::execute_or_recover(&state, &stats, command, is_retry)
            .await
            .map_err(|e| movement_error(&ctx, e))?
        {
            DispatchOutcome::Recorded(record) => {
                record.transfer_id.map(|t| (t, record.occurred_at))
            }
            DispatchOutcome::ClosedDayNotPosted => None,
        };
        let Some((t, at)) = posted else {
            state
                .db
                .run_in(&stats, move |s| {
                    s.execute(&CANCEL, &[&id, &client])?;
                    s.commit()
                })
                .await
                .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
            return Err(error(&ctx, StatusCode::CONFLICT));
        };
        transfer = Some(t);
        let number = no.clone();
        state
            .db
            .run_in(&stats, move |s| {
                let _: (i64, String, i64) = s.query_row(&LOCK_CONTRACT, &[&customer, &number])?;
                if s.execute(&FINISH, &[&t, &at, &id, &client])? > 0 {
                    let rows = s.query_all(&UNPAID, &[&id])?;
                    for (n, p) in allocate_repayment(rows, amount) {
                        s.execute(&PAY, &[&p, &p, &p, &at, &id, &n])?;
                    }
                    s.execute(&BALANCE, &[&amount, &amount, &amount, &at, &id])?;
                }
                s.commit()
            })
            .await
            .map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
    }
    Ok(api::ok(
        &ctx,
        json!({"contract_no":no,"transfer_id":transfer,"amount":amount}),
    ))
}
pub fn pending_domain() -> crate::shared::pending_operations::Domain {
    crate::shared::pending_operations::Domain {
        name: "installment",
        pending: SqlStmt {
            name: "installment.operator_pending",
            sql: "SELECT JSON_ARRAY('open', r.customer_id, r.idem_key RETURNING VARCHAR2(2000)), r.decided_at FROM installment_open_request r WHERE r.rejected=0 AND r.decided_at IS NOT NULL AND NOT EXISTS (SELECT 1 FROM installment_contract c WHERE c.customer_id=r.customer_id AND c.idem_key=r.idem_key) UNION ALL SELECT JSON_ARRAY('repay', r.customer_id, r.idem_key, r.contract_id RETURNING VARCHAR2(2000)), r.occurred_at FROM installment_repayment r WHERE r.transfer_id IS NULL AND r.rejected=0",
        },
        reconcile: reconcile_pending,
    }
}
fn reconcile_pending(
    state: AppState,
    ctx: RequestContext,
    stats: RequestStats,
    identity: String,
) -> crate::shared::pending_operations::Recovery {
    Box::pin(async move {
        let parts: serde_json::Value = serde_json::from_str(&identity)
            .map_err(|_| crate::shared::pending_operations::conflict(&ctx))?;
        let customer = parts[1]
            .as_i64()
            .ok_or_else(|| crate::shared::pending_operations::conflict(&ctx))?;
        let client = parts[2]
            .as_str()
            .ok_or_else(|| crate::shared::pending_operations::conflict(&ctx))?
            .to_owned();
        let contract = parts[3].as_i64();
        let movement_key = key(customer, contract, &client);
        let movement = product_movement::lookup(
            &state,
            &stats,
            &ctx.request_id,
            "installment",
            "installment-service",
            &movement_key,
        )
        .await
        .map_err(|_| ApiError::busy(&ctx))?;
        if movement.is_none() {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        }
        let saved_client = client.clone();
        let who = crate::shared::pending_operations::operator(customer);
        if let Some(id) = contract {
            let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, i64, DateTime<FixedOffset>)>(&SqlStmt { name: "installment.operator_repay", sql: "SELECT c.contract_no, r.amount, r.occurred_at FROM installment_repayment r JOIN installment_contract c ON c.contract_id=r.contract_id WHERE r.customer_id=:1 AND r.idem_key=:2 AND r.contract_id=:3 AND r.transfer_id IS NULL AND r.rejected=0" }, &[&customer, &saved_client, &id])).await.map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
            let Some((no, amount, now)) = saved else {
                return Err(crate::shared::pending_operations::conflict(&ctx));
            };
            repay(
                BusinessTime(now),
                State(state),
                ctx,
                Extension(stats),
                who,
                Path(no),
                Json(Repay {
                    idempotency_key: client,
                    amount,
                }),
            )
            .await
        } else {
            let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, i64, i64, DateTime<FixedOffset>)>(&SqlStmt { name: "installment.operator_open", sql: "SELECT linked_account_no, principal, installment_count, decided_at FROM installment_open_request WHERE customer_id=:1 AND idem_key=:2 AND rejected=0 AND decided_at IS NOT NULL" }, &[&customer, &saved_client])).await.map_err(|e| outcome::map_db_error(&ctx, "installment", &e))?;
            let Some((linked_account_no, principal, installment_count, now)) = saved else {
                return Err(crate::shared::pending_operations::conflict(&ctx));
            };
            open(
                BusinessTime(now),
                State(state),
                ctx,
                Extension(stats),
                who,
                Json(Open {
                    idempotency_key: client,
                    linked_account_no,
                    principal,
                    installment_count,
                }),
            )
            .await
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule() {
        let date = NaiveDate::from_ymd_opt(2024, 1, 31).unwrap();
        let rows = build_schedule(date, 11, 3);
        assert_eq!(
            rows[0],
            (1, NaiveDate::from_ymd_opt(2024, 2, 29).unwrap(), 3)
        );
        assert_eq!(rows[2].2, 5);
    }
    #[test]
    fn allocation() {
        assert_eq!(
            allocate_repayment(vec![(2, 3), (1, 6), (3, 2)], 5),
            vec![(2, 3), (1, 2)]
        );
    }
    #[test]
    fn keys() {
        let a = key(1, None, "abc");
        assert_eq!(a, key(1, None, "abc"));
        assert_eq!(a.len(), 64);
        assert_ne!(a, key(2, None, "abc"));
        assert_ne!(a, key(1, Some(2), "abc"));
        assert_ne!(key(1, Some(1), "abc"), key(1, Some(2), "abc"));
    }
}
