const ACCOUNT: SqlStmt = crate::sql_stmt!("pension.account", "sql/account.sql");
const ACCOUNTS: SqlStmt = crate::sql_stmt!("pension.accounts", "sql/accounts.sql");
const CREATE_ACCOUNT: SqlStmt =
    crate::sql_stmt!("pension.create_account", "sql/create_account.sql");
const FINISH: SqlStmt = crate::sql_stmt!("pension.finish", "sql/finish.sql");
const INSERT_TX: SqlStmt = crate::sql_stmt!("pension.insert_tx", "sql/insert_tx.sql");
const LINKED: SqlStmt = crate::sql_stmt!("pension.linked", "sql/linked.sql");
const LOCKED: SqlStmt = crate::sql_stmt!("pension.locked", "sql/locked.sql");
const OPERATION: SqlStmt = crate::sql_stmt!("pension.operation", "sql/operation.sql");
const OWNER: SqlStmt = crate::sql_stmt!("pension.owner", "sql/owner.sql");
const PENDING: SqlStmt = crate::sql_stmt!("pension.pending", "sql/pending.sql");
const RESERVE: SqlStmt = crate::sql_stmt!("pension.reserve", "sql/reserve.sql");
const TRANSACTIONS: SqlStmt = crate::sql_stmt!("pension.transactions", "sql/transactions.sql");
const UPDATE_ACCOUNT: SqlStmt =
    crate::sql_stmt!("pension.update_account", "sql/update_account.sql");
use crate::{
    app::AppState,
    core_rpc::movements::{
        CallerKind, MovementCommand, MovementError, MovementKind, MovementReason, MovementStatus,
    },
    shared::{
        api::{self, ApiError, codes},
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
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
type Time = DateTime<FixedOffset>;
type Reply = Result<Response, ApiError>;
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/pension/v1/accounts", get(list).post(open))
        .route("/pension/v1/accounts/{pension_no}", get(detail))
        .route(
            "/pension/v1/accounts/{pension_no}/contribute",
            post(contribute),
        )
        .route("/pension/v1/accounts/{pension_no}/withdraw", post(withdraw))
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
        status.canonical_reason().unwrap_or("Pension error"),
    )
}
fn database(ctx: &RequestContext, e: DbError) -> ApiError {
    tracing::error!(request_id=%ctx.request_id,error=%e,"pension database error");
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
    let accounts = state
        .db
        .run_in(&stats, move |s| rows(s, &ACCOUNTS, &[&who.customer_id]))
        .await
        .map_err(|e| database(&ctx, e))?;
    Ok(api::ok(&ctx, json!({"accounts":accounts})))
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
            let Some(mut account) = rows(s, &ACCOUNT, p)?.pop() else {
                return Ok(None);
            };
            account["transactions"] = json!(rows(s, &TRANSACTIONS, p)?);
            Ok(Some(account))
        })
        .await
        .map_err(|e| database(&ctx, e))?
        .ok_or_else(|| problem(&ctx, StatusCode::NOT_FOUND))?;
    Ok(api::ok(&ctx, body))
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenAccount {
    idempotency_key: String,
    linked_account_no: String,
    pension_type: String,
    #[serde(default)]
    initial_contribution: i64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contribution {
    idempotency_key: String,
    amount: i64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Withdrawal {
    idempotency_key: String,
    tx_type: String,
    amount: i64,
}
#[derive(Clone, Serialize, Deserialize)]
enum Action {
    Open(OpenAccount),
    Contribute(Contribution),
    Withdrawal(Withdrawal),
}

struct Prepared {
    is_retry: bool,
    key: String,
    no: String,
    account: String,
    linked_id: i64,
    amount: i64,
    decided: Time,
}
enum Start {
    Run(Prepared),
    Replay(Value),
    Error(StatusCode),
}
impl Action {
    fn prepare(
        &self,
        s: &mut Session,
        c: i64,
        mut no: String,
        now: Time,
    ) -> Result<Start, DbError> {
        let (op, client, amount) = match self {
            Self::Open(x) => {
                no = format!(
                    "PEN{}",
                    hex(&Sha256::digest(json!([c, x.idempotency_key]).to_string()))[..16]
                        .to_ascii_uppercase()
                );
                ("open", &x.idempotency_key, x.initial_contribution)
            }
            Self::Contribute(x) => ("contribute", &x.idempotency_key, x.amount),
            Self::Withdrawal(x) => ("withdraw", &x.idempotency_key, x.amount),
        };
        let valid = match self {
            Self::Open(x) => {
                matches!(x.pension_type.as_str(), "PERSONAL" | "IRP")
                    && (1..=16).contains(&x.linked_account_no.len())
                    && x.linked_account_no.bytes().all(|b| b.is_ascii_digit())
                    && amount >= 0
            }
            Self::Contribute(_) => amount >= 1,
            Self::Withdrawal(x) => {
                matches!(x.tx_type.as_str(), "PAYOUT" | "WITHDRAWAL") && amount >= 1
            }
        };
        let max_amount = match self {
            Self::Withdrawal(_) => 999_999_999_999,
            Self::Open(_) | Self::Contribute(_) => 50_000_000,
        };
        if !valid
            || amount > max_amount
            || !(1..=64).contains(&client.len())
            || !client.bytes().all(|b| (32..=126).contains(&b))
        {
            return Ok(Start::Error(StatusCode::BAD_REQUEST));
        }
        let key = hex(&Sha256::digest(
            json!(["pension", op, c, no, client]).to_string(),
        ));
        let body = json!(self).to_string();
        s.query_row::<i64>(&OWNER, &[&c])?;
        let saved = s.query_opt::<(String, Time, Option<String>)>(&OPERATION, &[&key])?;
        let decided = if let Some((prior, ts, result)) = &saved {
            if prior != &body {
                return Ok(Start::Error(StatusCode::CONFLICT));
            }
            if let Some(result) = result {
                return Ok(Start::Replay(parse(result.clone())?));
            }
            *ts
        } else {
            now
        };
        if saved.is_none() && s.query_opt::<String>(&PENDING, &[&no])?.is_some() {
            return Ok(Start::Error(StatusCode::CONFLICT));
        }
        let (account, linked_id) = if let Self::Open(x) = self {
            let Some(id) = s.query_opt::<i64>(
                &LINKED,
                &[&c, &x.linked_account_no, &i64::from(saved.is_some())],
            )?
            else {
                return Ok(Start::Error(StatusCode::NOT_FOUND));
            };
            (x.linked_account_no.clone(), id)
        } else {
            let Some((account, status, balance, total)) =
                s.query_opt::<(String, String, i64, i64)>(&LOCKED, &[&c, &no])?
            else {
                return Ok(Start::Error(StatusCode::NOT_FOUND));
            };
            if status == "CLOSED"
                || (op == "contribute" && status != "ACTIVE")
                || (op == "withdraw" && amount > balance)
                || (op == "contribute"
                    && total
                        .checked_add(amount)
                        .is_none_or(|v| v > 999_999_999_999_999))
            {
                let rejection = json!({"movement_rejected":true});
                if saved.is_none() {
                    s.execute(&RESERVE, &[&key, &no, &body, &decided])?;
                }
                s.execute(&FINISH, &[&rejection.to_string(), &key])?;
                s.commit()?;
                return Ok(Start::Replay(rejection));
            }
            (account, 0)
        };
        if saved.is_none() {
            s.execute(&RESERVE, &[&key, &no, &body, &now])?;
        }
        s.commit()?;
        Ok(Start::Run(Prepared {
            is_retry: saved.is_some(),
            key,
            no,
            account,
            linked_id,
            amount,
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
    let credit = matches!(action, Action::Withdrawal(_));
    let (movement, closed_day_rejected) = if p.amount > 0 {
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
                MovementReason::PensionPayout
            } else {
                MovementReason::PensionContribution
            },
            source_account_no: (!credit).then(|| p.account.clone()),
            target_account_no: credit.then(|| p.account.clone()),
            product_domain: "pension".into(),
            product_ref: p.no.clone(),
            idempotency_key: p.key.clone(),
            caller_kind: CallerKind::ProductService,
            caller_id: "pension".into(),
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
    } else {
        (None, false)
    };
    let request_id = ctx.request_id.clone();
    let body = state
        .db
        .run_in(&stats, move |s| {
            finish(s, c, &action, &p, movement, closed_day_rejected, request_id)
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
    request_id: String,
) -> Result<Value, DbError> {
    let (_, _, saved) = s.query_row::<(String, Time, Option<String>)>(&OPERATION, &[&p.key])?;
    if let Some(saved) = saved {
        return parse(saved);
    }
    let body = if closed_day_rejected
        || movement
            .as_ref()
            .is_some_and(|m| m.status == MovementStatus::Rejected)
    {
        json!({"movement_rejected":true})
    } else {
        let transfer = movement.as_ref().and_then(|m| m.transfer_id);
        let occurred = movement.as_ref().map_or(p.decided, |m| m.occurred_at);
        let kind = match action {
            Action::Open(x) => {
                s.execute(
                    &CREATE_ACCOUNT,
                    &[
                        &p.no,
                        &c,
                        &p.linked_id,
                        &p.account,
                        &x.pension_type,
                        &p.amount,
                        &p.amount,
                        &x.idempotency_key,
                        &p.decided,
                    ],
                )?;
                "CONTRIBUTION"
            }
            _ => {
                let (kind, added, withdrawn, received, delta) = match action {
                    Action::Withdrawal(x) if x.tx_type == "PAYOUT" => {
                        ("PAYOUT", 0, 0, p.amount, -p.amount)
                    }
                    Action::Withdrawal(_) => ("WITHDRAWAL", 0, p.amount, 0, -p.amount),
                    _ => ("CONTRIBUTION", p.amount, 0, 0, p.amount),
                };
                s.execute(
                    &UPDATE_ACCOUNT,
                    &[
                        &added, &withdrawn, &received, &delta, &kind, &p.amount, &p.no,
                    ],
                )?;
                kind
            }
        };
        if p.amount > 0 {
            s.execute(
                &INSERT_TX,
                &[&kind, &p.amount, &transfer, &p.key, &occurred, &p.no],
            )?;
        }
        let summary = parse(s.query_row(&ACCOUNT, &[&c, &p.no])?)?;
        json!(api::Envelope {
            api_tran_id: ulid::Ulid::new().to_string(),
            api_tran_dtm: p.decided.format("%Y%m%d%H%M%S%3f").to_string(),
            rsp_code: codes::SUCCESS,
            rsp_message: String::new(),
            request_id,
            body: summary,
        })
    };
    s.execute(&FINISH, &[&body.to_string(), &p.key])?;
    s.commit()?;
    Ok(body)
}
fn respond(ctx: &RequestContext, body: Value) -> Reply {
    if body.get("movement_rejected").is_some() {
        Err(problem(ctx, StatusCode::CONFLICT))
    } else {
        let mut response = Json(body).into_response();
        response
            .extensions_mut()
            .insert(crate::shared::outcome::ResponseMetadata {
                rsp_code: Some(codes::SUCCESS.to_owned()),
                ..Default::default()
            });
        Ok(response)
    }
}
async fn open(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Json(x): Json<OpenAccount>,
) -> Reply {
    process(state, ctx, stats, who, now, String::new(), Action::Open(x)).await
}
async fn contribute(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Contribution>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Contribute(x)).await
}
async fn withdraw(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Withdrawal>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Withdrawal(x)).await
}

pub fn pending_domain() -> crate::shared::pending_operations::Domain {
    crate::shared::pending_operations::Domain {
        name: "pension",
        pending: SqlStmt {
            name: "pension.operator_pending",
            sql: "SELECT operation_key, decided_at FROM pension_operation WHERE result IS NULL",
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
        let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, String, Option<i64>, Time)>(&SqlStmt { name: "pension.operator_intent", sql: "SELECT o.request_body, o.pension_lock, COALESCE(p.customer_id, a.customer_id), o.decided_at FROM pension_operation o LEFT JOIN pension_account p ON p.pension_no=o.pension_lock LEFT JOIN account a ON a.account_no=JSON_VALUE(o.request_body, '$.Open.linked_account_no') WHERE o.operation_key=:1 AND o.result IS NULL" }, &[&saved_key])).await.map_err(|e| database(&ctx, e))?;
        let Some((body, no, Some(customer), decided)) = saved else {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        };
        let action: Action = serde_json::from_str(&body)
            .map_err(|_| crate::shared::pending_operations::conflict(&ctx))?;
        let movement =
            product_movement::lookup(&state, &stats, &ctx.request_id, "pension", "pension", &key)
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
