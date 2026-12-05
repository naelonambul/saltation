const OPERATION: SqlStmt = crate::sql_stmt!("investment.operation", "sql/operation.sql");
const PENDING: SqlStmt = crate::sql_stmt!("investment.pending", "sql/pending.sql");
const RESERVE: SqlStmt = crate::sql_stmt!("investment.reserve", "sql/reserve.sql");
const FINISH: SqlStmt = crate::sql_stmt!("investment.finish", "sql/finish.sql");
const OWNER: SqlStmt = crate::sql_stmt!("investment.owner", "sql/owner.sql");
const LINKED: SqlStmt = crate::sql_stmt!("investment.linked", "sql/linked.sql");
const ACCOUNT: SqlStmt = crate::sql_stmt!("investment.account", "sql/account.sql");
const OPEN_ACCOUNT: SqlStmt = crate::sql_stmt!("investment.open_account", "sql/open_account.sql");
const CASH: SqlStmt = crate::sql_stmt!("investment.cash", "sql/cash.sql");
const HOLDING: SqlStmt = crate::sql_stmt!("investment.holding", "sql/holding.sql");
const OTHER_HOLDINGS: SqlStmt = crate::sql_stmt!(
    "investment.other_holdings_value",
    "sql/other_holdings_value.sql"
);
const UPDATE_HOLDING: SqlStmt =
    crate::sql_stmt!("investment.update_holding", "sql/update_holding.sql");
const INSERT_HOLDING: SqlStmt =
    crate::sql_stmt!("investment.insert_holding", "sql/insert_holding.sql");
const TRADE: SqlStmt = crate::sql_stmt!("investment.trade", "sql/trade.sql");
const ACCOUNTS: SqlStmt = crate::sql_stmt!("investment.accounts", "sql/accounts.sql");
const DETAIL: SqlStmt = crate::sql_stmt!("investment.detail", "sql/detail.sql");
const HOLDINGS: SqlStmt = crate::sql_stmt!("investment.holdings", "sql/holdings.sql");
const TRADES: SqlStmt = crate::sql_stmt!("investment.trades", "sql/trades.sql");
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
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
type Time = DateTime<FixedOffset>;
type Reply = Result<Response, ApiError>;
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
        status.canonical_reason().unwrap_or("Investment error"),
    )
}
fn database(ctx: &RequestContext, e: DbError) -> ApiError {
    tracing::error!(request_id=%ctx.request_id,error=%e,"investment database error");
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
async fn open(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Json(req): Json<Open>,
) -> Reply {
    let no = number("INV", json!([who.customer_id, req.idempotency_key]));
    process(state, ctx, stats, who, now, no, Action::Open(req)).await
}
async fn deposit(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
    Json(req): Json<Cash>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Deposit(req)).await
}
async fn withdraw(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
    Json(req): Json<Cash>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Withdraw(req)).await
}
async fn trade(
    BusinessTime(now): BusinessTime,
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
    Json(req): Json<Trade>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Trade(req)).await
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
    let request_id = ctx.request_id.clone();
    let start = state
        .db
        .run_in(&stats, move |s| request.prepare(s, c, no, now, &request_id))
        .await
        .map_err(|e| database(&ctx, e))?;
    let p = match start {
        Start::Run(p) => p,
        Start::Error(code) => return Err(problem(&ctx, code)),
        Start::Replay(value) => return respond(&ctx, value),
    };
    let credit = matches!(action, Action::Withdraw(_));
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
                MovementReason::InvestmentWithdrawal
            } else {
                MovementReason::InvestmentDeposit
            },
            source_account_no: (!credit).then(|| p.account.clone()),
            target_account_no: credit.then(|| p.account.clone()),
            product_domain: "investment".into(),
            product_ref: p.no.clone(),
            idempotency_key: p.key.clone(),
            caller_kind: CallerKind::ProductService,
            caller_id: "investment".into(),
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
            finish(
                s,
                c,
                &action,
                &p,
                movement,
                closed_day_rejected,
                &request_id,
            )
        })
        .await
        .map_err(|e| database(&ctx, e))?;
    respond(&ctx, body)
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
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/investment/v1/accounts", get(list).post(open))
        .route("/investment/v1/accounts/{inv_account_no}", get(detail))
        .route(
            "/investment/v1/accounts/{inv_account_no}/deposit",
            post(deposit),
        )
        .route(
            "/investment/v1/accounts/{inv_account_no}/withdraw",
            post(withdraw),
        )
        .route(
            "/investment/v1/accounts/{inv_account_no}/trades",
            post(trade),
        )
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Open {
    idempotency_key: String,
    linked_account_no: String,
    #[serde(default)]
    initial_deposit: i64,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cash {
    idempotency_key: String,
    amount: i64,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Trade {
    idempotency_key: String,
    side: String,
    symbol_code: String,
    symbol_name: String,
    quantity: i64,
    unit_price: i64,
}
#[derive(Clone, Serialize, Deserialize)]
enum Action {
    Open(Open),
    Deposit(Cash),
    Withdraw(Cash),
    Trade(Trade),
}
fn digest(tuple: Value) -> String {
    hex(&Sha256::digest(tuple.to_string()))
}
fn number(prefix: &str, tuple: Value) -> String {
    format!("{prefix}{}", digest(tuple)[..16].to_ascii_uppercase())
}
const LIMIT: i64 = 999_999_999_999_999;
struct Settlement {
    quantity: i64,
    cost: i64,
    average: i64,
    gross: i64,
}
struct Prepared {
    is_retry: bool,
    key: String,
    no: String,
    account: String,
    id: i64,
    amount: i64,
    balance: i64,
    decided: Time,
    settlement: Option<Settlement>,
}
enum Start {
    Run(Prepared),
    Replay(Value),
    Error(StatusCode),
}
impl Trade {
    fn gross(&self) -> Option<i64> {
        self.quantity
            .checked_mul(self.unit_price)
            .filter(|v| (1..=999_999_999_999).contains(v))
    }
    fn settle(
        &self,
        balance: i64,
        (qty, cost, _avg): (i64, i64, i64),
    ) -> Option<(i64, Settlement)> {
        let gross = self.gross()?;
        let (cash, quantity, cost) = if self.side == "BUY" {
            (
                balance.checked_sub(gross)?,
                qty.checked_add(self.quantity)?,
                cost.checked_add(gross)?,
            )
        } else {
            if qty <= 0 || self.quantity > qty {
                return None;
            }
            let remaining = qty.checked_sub(self.quantity)?;
            let next_cost = if remaining == 0 {
                0
            } else {
                i64::try_from(
                    i128::from(cost)
                        .checked_mul(i128::from(remaining))?
                        .checked_div(i128::from(qty))?,
                )
                .ok()?
            };
            (balance.checked_add(gross)?, remaining, next_cost)
        };
        if [cash, quantity, cost]
            .iter()
            .any(|x| !(0..=LIMIT).contains(x))
        {
            return None;
        }
        let market_value = quantity.checked_mul(self.unit_price)?;
        if market_value > LIMIT || cash.checked_add(market_value).is_none_or(|v| v > LIMIT) {
            return None;
        }
        Some((
            cash,
            Settlement {
                quantity,
                cost,
                average: cost.checked_div(quantity).unwrap_or(0),
                gross,
            },
        ))
    }
}
impl Action {
    fn identity(&self) -> (&'static str, &str) {
        match self {
            Self::Open(x) => ("open", &x.idempotency_key),
            Self::Deposit(x) => ("deposit", &x.idempotency_key),
            Self::Withdraw(x) => ("withdraw", &x.idempotency_key),
            Self::Trade(x) => ("trade", &x.idempotency_key),
        }
    }
    fn valid(&self) -> bool {
        let (_, k) = self.identity();
        (1..=64).contains(&k.len())
            && k.bytes().all(|b| (32..=126).contains(&b))
            && match self {
                Self::Open(x) => {
                    (0..=500_000_000).contains(&x.initial_deposit)
                        && (1..=16).contains(&x.linked_account_no.len())
                        && x.linked_account_no.bytes().all(|b| b.is_ascii_digit())
                }
                Self::Deposit(x) | Self::Withdraw(x) => (1..=500_000_000).contains(&x.amount),
                Self::Trade(x) => {
                    matches!(x.side.as_str(), "BUY" | "SELL")
                        && (1..=12).contains(&x.symbol_code.len())
                        && x.symbol_code
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                        && !x.symbol_name.trim().is_empty()
                        && x.symbol_name.chars().count() <= 64
                        && x.quantity > 0
                        && x.unit_price > 0
                        && x.gross().is_some()
                }
            }
    }
    fn prepare(
        &self,
        s: &mut Session,
        c: i64,
        no: String,
        now: Time,
        request_id: &str,
    ) -> Result<Start, DbError> {
        s.query_row::<i64>(&OWNER, &[&c])?;
        let (op, client) = self.identity();
        let key = digest(json!(["investment", op, c, no, client]));
        let body = json!(self).to_string();
        let saved = s.query_opt::<(String, Time, Option<String>)>(&OPERATION, &[&key])?;
        let mut decided = now;
        if let Some((prior, at, result)) = &saved {
            if prior != &body {
                return Ok(Start::Error(StatusCode::CONFLICT));
            }
            if let Some(value) = result {
                return Ok(Start::Replay(parse(value.clone())?));
            }
            decided = *at;
        }
        if saved.is_none() && s.query_opt::<String>(&PENDING, &[&no])?.is_some() {
            return Ok(Start::Error(StatusCode::CONFLICT));
        }
        let mut settlement = None;
        let (id, account, amount, balance) = if let Self::Open(x) = self {
            let Some(id) = s.query_opt::<i64>(
                &LINKED,
                &[&c, &x.linked_account_no, &i64::from(saved.is_some())],
            )?
            else {
                return Ok(Start::Error(StatusCode::NOT_FOUND));
            };
            (
                id,
                x.linked_account_no.clone(),
                x.initial_deposit,
                x.initial_deposit,
            )
        } else {
            let Some((id, account, balance)) =
                s.query_opt::<(i64, String, i64)>(&ACCOUNT, &[&c, &no])?
            else {
                return Ok(Start::Error(StatusCode::NOT_FOUND));
            };
            let (amount, next) = match self {
                Self::Deposit(x) => {
                    let Some(cash) = balance.checked_add(x.amount).filter(|v| *v <= LIMIT) else {
                        return Ok(Start::Error(StatusCode::BAD_REQUEST));
                    };
                    let holdings: Vec<(i64, i64)> = s.query_all(&OTHER_HOLDINGS, &[&id, &"!"])?;
                    let mut total_val = Some(cash);
                    for (q, p) in holdings {
                        total_val = total_val
                            .and_then(|acc| q.checked_mul(p).and_then(|mv| acc.checked_add(mv)));
                    }
                    if total_val.is_none_or(|v| v > LIMIT) {
                        return Ok(Start::Error(StatusCode::BAD_REQUEST));
                    }
                    (x.amount, Some(cash))
                }
                Self::Withdraw(x) => (x.amount, balance.checked_sub(x.amount)),
                Self::Trade(x) => {
                    let holding = s
                        .query_opt(&HOLDING, &[&id, &x.symbol_code])?
                        .unwrap_or_default();
                    let Some((cash, trade)) = x.settle(balance, holding) else {
                        return Ok(Start::Error(StatusCode::BAD_REQUEST));
                    };
                    let others: Vec<(i64, i64)> =
                        s.query_all(&OTHER_HOLDINGS, &[&id, &x.symbol_code])?;
                    let mut total_val = trade
                        .quantity
                        .checked_mul(x.unit_price)
                        .and_then(|mv| mv.checked_add(cash));
                    for (q, p) in others {
                        total_val = total_val
                            .and_then(|acc| q.checked_mul(p).and_then(|mv| acc.checked_add(mv)));
                    }
                    if total_val.is_none_or(|v| v > LIMIT) {
                        return Ok(Start::Error(StatusCode::BAD_REQUEST));
                    }
                    settlement = Some(trade);
                    (0, Some(cash))
                }
                Self::Open(_) => unreachable!(),
            };
            let Some(next) = next.filter(|x| (0..=LIMIT).contains(x)) else {
                return Ok(Start::Error(StatusCode::BAD_REQUEST));
            };
            (id, account, amount, next)
        };
        if saved.is_none() {
            s.execute(&RESERVE, &[&key, &no, &body, &now])?;
        }
        let prepared = Prepared {
            is_retry: saved.is_some(),
            key,
            no,
            account,
            id,
            amount,
            balance,
            decided,
            settlement,
        };
        if amount == 0 {
            return finish(s, c, self, &prepared, None, false, request_id).map(Start::Replay);
        }
        s.commit()?;
        Ok(Start::Run(prepared))
    }
}
fn finish(
    s: &mut Session,
    c: i64,
    action: &Action,
    p: &Prepared,
    movement: Option<crate::core_rpc::movements::MovementRecord>,
    closed_day_rejected: bool,
    request_id: &str,
) -> Result<Value, DbError> {
    s.query_row::<i64>(&OWNER, &[&c])?;
    let (_, _, result) = s.query_row::<(String, Time, Option<String>)>(&OPERATION, &[&p.key])?;
    if let Some(value) = result {
        return parse(value);
    }
    let body = if closed_day_rejected
        || movement
            .as_ref()
            .is_some_and(|r| r.status == MovementStatus::Rejected)
    {
        json!({"movement_rejected":true})
    } else {
        let (_, client) = action.identity();
        let mut body =
            json!({"institution_code":BANK_CODE,"inv_account_no":p.no,"cash_balance":p.balance});
        if let Action::Open(_) = action {
            s.execute(
                &OPEN_ACCOUNT,
                &[
                    &p.no, &c, &p.id, &p.account, &p.balance, &client, &p.decided,
                ],
            )?;
        } else {
            s.execute(&CASH, &[&p.balance, &p.id])?;
        }
        if let (Action::Trade(x), Some(t)) = (action, &p.settlement) {
            let params: &[&dyn ToSql] = &[
                &x.symbol_name,
                &t.quantity,
                &t.cost,
                &t.average,
                &x.unit_price,
                &p.decided,
                &p.id,
                &x.symbol_code,
            ];
            if s.execute(&UPDATE_HOLDING, params)? == 0 {
                s.execute(&INSERT_HOLDING, params)?;
            }
            let trade_no = number("TRD", json!([p.no, client]));
            s.execute(
                &TRADE,
                &[
                    &trade_no,
                    &p.id,
                    &c,
                    &x.side,
                    &x.symbol_code,
                    &x.symbol_name,
                    &x.quantity,
                    &x.unit_price,
                    &t.gross,
                    &p.balance,
                    &client,
                    &p.decided,
                ],
            )?;
            body = json!({"trade_no":trade_no,"gross_amount":t.gross,"cash_balance_after":p.balance,"traded_at":p.decided});
        }
        body
    };
    let mut body = body;
    body["request_id"] = json!(request_id);
    body["api_tran_id"] = json!(ulid::Ulid::new().to_string());
    body["api_tran_dtm"] = json!(p.decided.format("%Y%m%d%H%M%S%3f").to_string());
    body["rsp_code"] = json!(codes::SUCCESS);
    body["rsp_message"] = json!("");
    s.execute(&FINISH, &[&body.to_string(), &p.key])?;
    s.commit()?;
    Ok(body)
}
async fn list(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
) -> Reply {
    read(state, ctx, stats, who, None).await
}
async fn detail(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    Path(no): Path<String>,
) -> Reply {
    read(state, ctx, stats, who, Some(no)).await
}
async fn read(
    state: AppState,
    ctx: RequestContext,
    stats: RequestStats,
    who: AuthCustomer,
    no: Option<String>,
) -> Reply {
    require(&ctx, &who, "inquiry")?;
    let c = who.customer_id;
    let body = state
        .db
        .run_in(&stats, move |s| {
            s.query_row::<i64>(&OWNER, &[&c])?;
            let mut accounts = if let Some(no) = &no {
                rows(s, &DETAIL, &[&c, no])?
            } else {
                rows(s, &ACCOUNTS, &[&c])?
            };
            for a in &mut accounts {
                let number = a["inv_account_no"].as_str().unwrap_or_default().to_owned();
                let params: &[&dyn ToSql] = &[&c, &number];
                let mut holdings = rows(s, &HOLDINGS, params)?;
                let mut total = 0i64;
                for h in &mut holdings {
                    let Some(value) = h["quantity"]
                        .as_i64()
                        .and_then(|q| q.checked_mul(h["last_unit_price"].as_i64()?))
                    else {
                        return Ok(Err(StatusCode::BAD_REQUEST));
                    };
                    h["market_value"] = json!(value);
                    let Some(sum) = total.checked_add(value) else {
                        return Ok(Err(StatusCode::BAD_REQUEST));
                    };
                    total = sum;
                }
                let Some(value) = a["cash_balance"]
                    .as_i64()
                    .and_then(|cash| cash.checked_add(total))
                else {
                    return Ok(Err(StatusCode::BAD_REQUEST));
                };
                a["holdings_value"] = json!(total);
                a["total_valuation"] = json!(value);
                if no.is_some() {
                    a["holdings"] = json!(holdings);
                    a["trades"] = json!(rows(s, &TRADES, params)?);
                }
            }
            Ok(if no.is_some() {
                accounts.pop().ok_or(StatusCode::NOT_FOUND)
            } else {
                Ok(json!({"accounts":accounts}))
            })
        })
        .await
        .map_err(|e| database(&ctx, e))?
        .map_err(|code| problem(&ctx, code))?;
    Ok(api::ok(&ctx, body))
}

pub fn pending_domain() -> crate::shared::pending_operations::Domain {
    crate::shared::pending_operations::Domain {
        name: "investment",
        pending: SqlStmt {
            name: "investment.operator_pending",
            sql: "SELECT operation_key, decided_at FROM investment_operation WHERE result IS NULL",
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
        let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, String, Option<i64>, Time)>(&SqlStmt { name: "investment.operator_intent", sql: "SELECT o.request_body, o.account_lock, COALESCE(p.customer_id, a.customer_id), o.decided_at FROM investment_operation o LEFT JOIN investment_account p ON p.inv_account_no=o.account_lock LEFT JOIN account a ON a.account_no=JSON_VALUE(o.request_body, '$.Open.linked_account_no') WHERE o.operation_key=:1 AND o.result IS NULL" }, &[&saved_key])).await.map_err(|e| database(&ctx, e))?;
        let Some((body, no, Some(customer), decided)) = saved else {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        };
        let action: Action = serde_json::from_str(&body)
            .map_err(|_| crate::shared::pending_operations::conflict(&ctx))?;
        let movement = product_movement::lookup(
            &state,
            &stats,
            &ctx.request_id,
            "investment",
            "investment",
            &key,
        )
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

#[cfg(test)]
mod tests {
    use super::{LIMIT, Trade};

    fn trade(side: &str, quantity: i64, unit_price: i64) -> Trade {
        Trade {
            idempotency_key: "settlement-test".into(),
            side: side.into(),
            symbol_code: "TEST".into(),
            symbol_name: "Test".into(),
            quantity,
            unit_price,
        }
    }

    #[test]
    fn sell_requires_positive_sufficient_holdings() {
        for holding in [(0, 0, 0), (0, 100, 10), (-1, 100, 10), (1, 100, 100)] {
            assert!(trade("SELL", 2, 10).settle(100, holding).is_none());
        }
    }

    #[test]
    fn partial_sale_preserves_proportional_cost_with_integer_rounding() {
        let (cash, holding) = trade("SELL", 1, 2).settle(100, (3, 5, 1)).unwrap();
        assert_eq!(
            (
                cash,
                holding.quantity,
                holding.cost,
                holding.average,
                holding.gross
            ),
            (102, 2, 3, 1, 2)
        );
    }

    #[test]
    fn full_liquidation_clears_cost_and_repeated_sale_is_rejected() {
        let sell = trade("SELL", 2, 2);
        let (cash, holding) = sell.settle(100, (2, 3, 1)).unwrap();
        assert_eq!(
            (
                cash,
                holding.quantity,
                holding.cost,
                holding.average,
                holding.gross
            ),
            (104, 0, 0, 0, 4)
        );
        assert!(
            sell.settle(cash, (holding.quantity, holding.cost, holding.average))
                .is_none()
        );
    }

    #[test]
    fn buy_requires_cash_and_accumulates_cost() {
        let buy = trade("BUY", 2, 10);
        assert!(buy.settle(19, (0, 0, 0)).is_none());
        let (cash, holding) = buy.settle(20, (1, 5, 5)).unwrap();
        assert_eq!(
            (cash, holding.quantity, holding.cost, holding.average),
            (0, 3, 25, 8)
        );
    }

    #[test]
    fn settlement_rejects_numeric_overflow_and_storage_bounds() {
        for (side, quantity, price, cash, holding) in [
            ("BUY", i64::MAX, 2, LIMIT, (0, 0, 0)),
            ("BUY", 1, 1_000_000_000_000, LIMIT, (0, 0, 0)),
            ("BUY", 1, 1, 1, (i64::MAX, 0, 0)),
            ("BUY", 1, 1, 1, (0, i64::MAX, 0)),
            ("BUY", 1, 1, i64::MIN, (0, 0, 0)),
            ("BUY", 1, 1, 1, (LIMIT, 0, 0)),
            ("BUY", 1, 1, 1, (0, LIMIT, 0)),
            ("BUY", 1, 10_000, 10_000, (LIMIT - 1, 0, 0)),
            ("BUY", 1, 2, 2, (LIMIT - 1, 0, 0)),
            ("BUY", 1, 1, LIMIT, (1, 0, 0)),
            ("SELL", 1, 1, i64::MAX, (1, 1, 1)),
            ("SELL", 1, 1, LIMIT, (1, 1, 1)),
        ] {
            assert!(
                trade(side, quantity, price).settle(cash, holding).is_none(),
                "{side} {quantity} {price} {cash} {holding:?}"
            );
        }
    }

    #[test]
    fn settlement_accepts_exact_limits_and_wide_proportional_product() {
        let (cash, holding) = trade("SELL", 1, 1).settle(0, (LIMIT, LIMIT, 1)).unwrap();
        assert_eq!(
            (cash, holding.quantity, holding.cost, holding.average),
            (1, LIMIT - 1, LIMIT - 1, 1)
        );
        let (cash, holding) = trade("BUY", 1, 999_999_999_999)
            .settle(999_999_999_999, (0, 0, 0))
            .unwrap();
        assert_eq!((cash, holding.gross), (0, 999_999_999_999));
    }
}
