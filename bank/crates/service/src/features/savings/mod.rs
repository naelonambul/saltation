const RESERVE: SqlStmt = crate::sql_stmt!("savings.reserve", "sql/reserve.sql");
const OPERATION: SqlStmt = crate::sql_stmt!("savings.operation", "sql/operation.sql");
const FINISH: SqlStmt = crate::sql_stmt!("savings.finish", "sql/finish.sql");
const PENDING: SqlStmt = crate::sql_stmt!("savings.pending", "sql/pending.sql");
const OWNER: SqlStmt = crate::sql_stmt!("savings.owner", "sql/owner.sql");
const ACCOUNT: SqlStmt = crate::sql_stmt!("savings.account", "sql/account.sql");
const LOCK_PLAN: SqlStmt = crate::sql_stmt!("savings.lock_plan", "sql/lock_plan.sql");
const DUE: SqlStmt = crate::sql_stmt!("savings.due", "sql/due.sql");
const INSERT_PLAN: SqlStmt = crate::sql_stmt!("savings.insert_plan", "sql/insert_plan.sql");
const SCHEDULE: SqlStmt = crate::sql_stmt!("savings.schedule", "sql/schedule.sql");
const PAY: SqlStmt = crate::sql_stmt!("savings.pay", "sql/pay.sql");
const TOTAL: SqlStmt = crate::sql_stmt!("savings.total", "sql/total.sql");
const CLOSE: SqlStmt = crate::sql_stmt!("savings.close", "sql/close.sql");
const PLAN: SqlStmt = crate::sql_stmt!("savings.plan", "sql/plan.sql");
const PLANS: SqlStmt = crate::sql_stmt!("savings.plans", "sql/plans.sql");
const SCHEDULES: SqlStmt = crate::sql_stmt!("savings.schedules", "sql/schedules.sql");
use crate::{
    app::AppState,
    core_rpc::movements::{
        CallerKind, MovementCommand, MovementError, MovementKind, MovementReason, MovementStatus,
    },
    shared::{
        api::{self, ApiError, codes, fields::BANK_CODE},
        auth::{AuthCustomer, hex},
        context::{BusinessTime, RequestContext},
        db::{DbError, Session, SqlStmt, ToSql},
        product_movement,
        telemetry::RequestStats,
    },
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use chrono::{DateTime, FixedOffset, Months};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
type Time = DateTime<FixedOffset>;
type Reply = Result<Response, ApiError>;
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/savings/v1/plans", get(list).post(enroll))
        .route("/savings/v1/plans/{plan_no}", get(detail))
        .route("/savings/v1/plans/{plan_no}/contribute", post(contribute))
        .route("/savings/v1/plans/{plan_no}/close", post(close))
}
fn require(ctx: &RequestContext, who: &AuthCustomer, scope: &str) -> Result<(), ApiError> {
    if who.has_scope(scope) {
        Ok(())
    } else {
        Err(ApiError::new(
            ctx,
            StatusCode::FORBIDDEN,
            codes::UNAUTHORIZED,
            "Insufficient scope",
        ))
    }
}
fn problem(ctx: &RequestContext, status: StatusCode) -> ApiError {
    ApiError::new(
        ctx,
        status,
        if status == StatusCode::NOT_FOUND {
            codes::NOT_FOUND
        } else {
            codes::INVALID_PARAMETER
        },
        status.canonical_reason().unwrap_or("Savings error"),
    )
}
fn database(ctx: &RequestContext, e: DbError) -> ApiError {
    tracing::error!(request_id=%ctx.request_id,error=%e,"savings database error");
    if matches!(e, DbError::Busy) {
        ApiError::busy(ctx)
    } else {
        ApiError::internal(ctx)
    }
}
fn parse(s: String) -> Result<Value, DbError> {
    serde_json::from_str(&s).map_err(|e| DbError::Config(e.to_string()))
}
fn rows(s: &mut Session, q: &SqlStmt, p: &[&dyn ToSql]) -> Result<Vec<Value>, DbError> {
    s.query_all::<String>(q, p)?
        .into_iter()
        .map(parse)
        .collect()
}
async fn list(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Reply {
    require(&ctx, &who, "inquiry")?;
    let plans = state
        .db
        .run_in(&stats, move |s| rows(s, &PLANS, &[&who.customer_id]))
        .await
        .map_err(|e| database(&ctx, e))?;
    Ok(api::ok(&ctx, json!({"plans":plans})))
}
async fn detail(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
) -> Reply {
    require(&ctx, &who, "inquiry")?;
    let body = state
        .db
        .run_in(&stats, move |s| {
            let p: &[&dyn ToSql] = &[&who.customer_id, &no];
            let Some(mut plan) = rows(s, &PLAN, p)?.pop() else {
                return Ok(None);
            };
            plan["schedules"] = json!(rows(s, &SCHEDULES, p)?);
            Ok(Some(plan))
        })
        .await
        .map_err(|e| database(&ctx, e))?
        .ok_or_else(|| problem(&ctx, StatusCode::NOT_FOUND))?;
    Ok(api::ok(&ctx, body))
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    idempotency_key: String,
    linked_account_no: String,
    monthly_amount: i64,
    term_months: u32,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payment {
    idempotency_key: String,
}
#[derive(Clone, Serialize, Deserialize)]
enum Action {
    Enroll(Enrollment),
    Contribute(Payment),
    Close(Payment),
}
struct Prepared {
    is_retry: bool,
    key: String,
    no: String,
    account: String,
    id: i64,
    seq: i64,
    amount: i64,
    total: i64,
    decided: Time,
}
enum Start {
    Run(Prepared),
    Replay(Value),
    Error(StatusCode),
}
impl Action {
    fn key(&self) -> &str {
        match self {
            Self::Enroll(x) => &x.idempotency_key,
            Self::Contribute(x) | Self::Close(x) => &x.idempotency_key,
        }
    }
    fn valid(&self) -> bool {
        let key = self.key();
        (1..=64).contains(&key.len())
            && key.bytes().all(|b| (32..=126).contains(&b))
            && match self {
                Self::Enroll(x) => {
                    (1..=16).contains(&x.linked_account_no.len())
                        && x.linked_account_no.bytes().all(|b| b.is_ascii_digit())
                        && (10000..=5000000).contains(&x.monthly_amount)
                        && (3..=60).contains(&x.term_months)
                }
                _ => true,
            }
    }
    fn prepare(
        &self,
        s: &mut Session,
        c: i64,
        mut no: String,
        now: Time,
    ) -> Result<Start, DbError> {
        s.query_row::<i64>(&OWNER, &[&c])?;
        let op = match self {
            Self::Enroll(_) => {
                let hash = hex(&Sha256::digest(json!([c, self.key()]).to_string()));
                no = format!("SAV{}", hash[..16].to_ascii_uppercase());
                "open"
            }
            Self::Contribute(_) => "contribute",
            Self::Close(_) => "close",
        };
        let key = hex(&Sha256::digest(
            json!(["savings", op, c, no, self.key()]).to_string(),
        ));
        let body = json!(self).to_string();
        let saved = s.query_opt::<(String, Time, Option<String>)>(&OPERATION, &[&key])?;
        let decided = match &saved {
            Some((prior, _, _)) if prior != &body => return Ok(Start::Error(StatusCode::CONFLICT)),
            Some((_, _, Some(result))) => return Ok(Start::Replay(parse(result.clone())?)),
            Some((_, at, _)) => *at,
            None => now,
        };
        let (id, account, seq, amount, total) = match self {
            Self::Enroll(x) => {
                let Some(id) = s.query_opt::<i64>(
                    &ACCOUNT,
                    &[&c, &x.linked_account_no, &i64::from(saved.is_some())],
                )?
                else {
                    return Ok(Start::Error(StatusCode::NOT_FOUND));
                };
                (id, x.linked_account_no.clone(), 1, x.monthly_amount, 0)
            }
            _ => {
                let Some((id, account, status, monthly, total)) =
                    s.query_opt::<(i64, String, String, i64, i64)>(&LOCK_PLAN, &[&c, &no])?
                else {
                    return Ok(Start::Error(StatusCode::NOT_FOUND));
                };
                match self {
                    Self::Close(_) if matches!(status.as_str(), "ACTIVE" | "MATURED") => {
                        (id, account, 0, total, total)
                    }
                    Self::Contribute(_) if status == "ACTIVE" => {
                        let Some(seq) = s.query_row::<Option<i64>>(&DUE, &[&id])? else {
                            return Ok(Start::Error(StatusCode::CONFLICT));
                        };
                        (id, account, seq, monthly, total)
                    }
                    _ => return Ok(Start::Error(StatusCode::CONFLICT)),
                }
            }
        };
        if saved.is_none() {
            if s.query_opt::<String>(&PENDING, &[&no])?.is_some() {
                return Ok(Start::Error(StatusCode::CONFLICT));
            }
            s.execute(&RESERVE, &[&key, &no, &body, &now])?;
        }
        s.commit()?;
        Ok(Start::Run(Prepared {
            is_retry: saved.is_some(),
            key,
            no,
            account,
            id,
            seq,
            amount,
            total,
            decided,
        }))
    }
}
async fn process(
    state: AppState,
    ctx: RequestContext,
    stats: RequestStats,
    who: AuthCustomer,
    now: Time,
    no: String,
    action: Action,
) -> Reply {
    require(&ctx, &who, "transfer")?;
    if !action.valid() {
        return Err(problem(&ctx, StatusCode::BAD_REQUEST));
    }
    let c = who.customer_id;
    let request = action.clone();
    let start = state
        .db
        .run_in(&stats, move |s| request.prepare(s, c, no, now))
        .await
        .map_err(|e| database(&ctx, e))?;
    let p = match start {
        Start::Run(p) => p,
        Start::Error(code) => return Err(problem(&ctx, code)),
        Start::Replay(value) => return respond(&ctx, value),
    };
    let credit = matches!(action, Action::Close(_));
    let (movement, closed_day_rejected) = if credit && p.amount == 0 {
        (None, false)
    } else {
        let command = MovementCommand {
            ctx: ctx.clone(),
            now: p.decided,
            amount: p.amount,
            kind: if credit {
                MovementKind::Credit
            } else {
                MovementKind::Debit
            },
            reason: if credit {
                MovementReason::SavingsPayout
            } else {
                MovementReason::SavingsContribution
            },
            source_account_no: (!credit).then(|| p.account.clone()),
            target_account_no: credit.then(|| p.account.clone()),
            product_domain: "savings".into(),
            product_ref: p.no.clone(),
            idempotency_key: p.key.clone(),
            caller_kind: CallerKind::ProductService,
            caller_id: "savings".into(),
            print_content: None,
        };
        match product_movement::execute_or_recover(&state, &stats, command, p.is_retry)
            .await
            .map_err(|e| match e {
                MovementError::Db(e) => database(&ctx, e),
                MovementError::Invalid => problem(&ctx, StatusCode::BAD_REQUEST),
                MovementError::Conflict => problem(&ctx, StatusCode::CONFLICT),
            })? {
            product_movement::DispatchOutcome::Recorded(record) => (Some(record), false),
            product_movement::DispatchOutcome::ClosedDayNotPosted => (None, true),
        }
    };
    let body = state
        .db
        .run_in(&stats, move |s| {
            finish(s, c, &action, &p, movement, closed_day_rejected)
        })
        .await
        .map_err(|e| database(&ctx, e))?;
    respond(&ctx, body)
}
fn finish(
    s: &mut Session,
    c: i64,
    action: &Action,
    p: &Prepared,
    movement: Option<crate::core_rpc::movements::MovementRecord>,
    closed_day_rejected: bool,
) -> Result<Value, DbError> {
    s.query_row::<i64>(&OWNER, &[&c])?;
    let (_, _, saved): (String, Time, Option<String>) = s.query_row(&OPERATION, &[&p.key])?;
    if let Some(result) = saved {
        return parse(result);
    }
    let body = if closed_day_rejected
        || movement
            .as_ref()
            .is_some_and(|m| m.status == MovementStatus::Rejected)
    {
        json!({"movement_rejected":true})
    } else {
        let at = movement.as_ref().map_or(p.decided, |m| m.occurred_at);
        let transfer = movement
            .map(|m| {
                m.transfer_id
                    .ok_or_else(|| DbError::Config("missing savings transfer".into()))
            })
            .transpose()?;
        match action {
            Action::Enroll(x) => {
                let date = |months| {
                    at.date_naive()
                        .checked_add_months(Months::new(months))
                        .ok_or_else(|| DbError::Config("unsupported savings date".into()))
                };
                s.execute(
                    &INSERT_PLAN,
                    &[
                        &p.no,
                        &c,
                        &p.id,
                        &p.account,
                        &p.amount,
                        &p.amount,
                        &i64::from(x.term_months),
                        &x.idempotency_key,
                        &at,
                        &date(x.term_months)?,
                    ],
                )?;
                for n in 1..=x.term_months {
                    let first = n == 1;
                    s.execute(
                        &SCHEDULE,
                        &[
                            &i64::from(n),
                            &date(n - 1)?,
                            &p.amount,
                            &if first { "PAID" } else { "SCHEDULED" },
                            &if first { transfer } else { None },
                            &first.then_some(at),
                            &p.no,
                        ],
                    )?;
                }
                json!({"plan_no":p.no,"institution_code":BANK_CODE,"opened_at":at})
            }
            Action::Contribute(_) => {
                s.execute(&PAY, &[&transfer, &at, &p.id, &p.seq])?;
                let status = if s.query_row::<Option<i64>>(&DUE, &[&p.id])?.is_none() {
                    "MATURED"
                } else {
                    "ACTIVE"
                };
                let total = p
                    .total
                    .checked_add(p.amount)
                    .ok_or_else(|| DbError::Config("savings total overflow".into()))?;
                s.execute(&TOTAL, &[&total, &status, &p.id])?;
                json!({"plan_no":p.no,"seq":p.seq,"amount":p.amount,"status":status,"total_paid_amount":total,"transfer_id":transfer,"paid_at":at})
            }
            Action::Close(_) => {
                s.execute(&CLOSE, &[&at, &p.id])?;
                json!({"plan_no":p.no,"status":"CLOSED","payout_amount":p.amount,"transfer_id":transfer,"closed_at":at})
            }
        }
    };
    s.execute(&FINISH, &[&body.to_string(), &p.key])?;
    s.commit()?;
    Ok(body)
}
fn respond(ctx: &RequestContext, body: Value) -> Reply {
    if body.get("movement_rejected").is_some() {
        Err(problem(ctx, StatusCode::CONFLICT))
    } else {
        Ok(api::ok(ctx, body))
    }
}
async fn enroll(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Json(x): Json<Enrollment>,
) -> Reply {
    process(
        state,
        ctx,
        stats,
        who,
        now,
        String::new(),
        Action::Enroll(x),
    )
    .await
}
async fn contribute(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Payment>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Contribute(x)).await
}
async fn close(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Payment>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Close(x)).await
}

pub fn pending_domain() -> crate::shared::pending_operations::Domain {
    crate::shared::pending_operations::Domain {
        name: "savings",
        pending: SqlStmt {
            name: "savings.operator_pending",
            sql: "SELECT operation_key, decided_at FROM savings_operation WHERE result IS NULL",
        },
        reconcile: reconcile_pending,
    }
}
fn reconcile_pending(
    state: AppState,
    ctx: RequestContext,
    stats: RequestStats,
    key: String,
) -> crate::shared::pending_operations::Recovery {
    Box::pin(async move {
        let saved_key = key.clone();
        let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, String, Option<i64>, Time)>(&SqlStmt { name: "savings.operator_intent", sql: "SELECT o.request_body, o.plan_lock, COALESCE(p.customer_id, a.customer_id), o.decided_at FROM savings_operation o LEFT JOIN savings_plan p ON p.plan_no=o.plan_lock LEFT JOIN account a ON a.account_no=JSON_VALUE(o.request_body, '$.Enroll.linked_account_no') WHERE o.operation_key=:1 AND o.result IS NULL" }, &[&saved_key])).await.map_err(|e| database(&ctx, e))?;
        let Some((body, no, Some(customer), decided)) = saved else {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        };
        let action: Action = serde_json::from_str(&body)
            .map_err(|_| crate::shared::pending_operations::conflict(&ctx))?;
        let movement =
            product_movement::lookup(&state, &stats, &ctx.request_id, "savings", "savings", &key)
                .await
                .map_err(|_| ApiError::busy(&ctx))?;
        if movement.is_none() {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        }
        process(
            state,
            ctx,
            stats,
            crate::shared::pending_operations::operator(customer),
            decided,
            no,
            action,
        )
        .await
    })
}
