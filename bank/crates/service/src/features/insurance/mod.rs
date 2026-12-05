pub(crate) fn decide_claim(
    policy_status: &str,
    coverage_limit: i64,
    total_paid_claims: i64,
    claim_amount: i64,
) -> (bool, i64, Option<&'static str>) {
    if policy_status != "ACTIVE" {
        return (false, 0, Some("POLICY_NOT_ACTIVE"));
    }
    if claim_amount <= 0 || total_paid_claims.saturating_add(claim_amount) > coverage_limit {
        return (false, 0, Some("COVERAGE_LIMIT_EXCEEDED"));
    }
    (true, claim_amount, None)
}

const LOCK_ACCOUNT: SqlStmt = crate::sql_stmt!("insurance.lock_account", "sql/lock_account.sql");
const ACCOUNT: SqlStmt = crate::sql_stmt!("insurance.account", "sql/account.sql");
const BILL: SqlStmt = crate::sql_stmt!("insurance.bill", "sql/bill.sql");
const BILLS: SqlStmt = crate::sql_stmt!("insurance.bills", "sql/bills.sql");
const CLAIM: SqlStmt = crate::sql_stmt!("insurance.claim", "sql/claim.sql");
const CLAIMS: SqlStmt = crate::sql_stmt!("insurance.claims", "sql/claims.sql");
const DUE: SqlStmt = crate::sql_stmt!("insurance.due", "sql/due.sql");
const FINISH: SqlStmt = crate::sql_stmt!("insurance.finish", "sql/finish.sql");
const INSURED_PARTIES: SqlStmt =
    crate::sql_stmt!("insurance.insured_parties", "sql/insured_parties.sql");
const INSERT_INSURED_PARTY: SqlStmt = crate::sql_stmt!(
    "insurance.insert_insured_party",
    "sql/insert_insured_party.sql"
);
const INSERT_POLICY: SqlStmt = crate::sql_stmt!("insurance.insert_policy", "sql/insert_policy.sql");
const LOCK_POLICY: SqlStmt = crate::sql_stmt!("insurance.lock_policy", "sql/lock_policy.sql");
const NEXT: SqlStmt = crate::sql_stmt!("insurance.next", "sql/next.sql");
const OPERATION: SqlStmt = crate::sql_stmt!("insurance.operation", "sql/operation.sql");
const PAY: SqlStmt = crate::sql_stmt!("insurance.pay", "sql/pay.sql");
const PENDING: SqlStmt = crate::sql_stmt!("insurance.pending", "sql/pending.sql");
const POLICIES: SqlStmt = crate::sql_stmt!("insurance.policies", "sql/policies.sql");
const POLICY: SqlStmt = crate::sql_stmt!("insurance.policy", "sql/policy.sql");
const RESERVE: SqlStmt = crate::sql_stmt!("insurance.reserve", "sql/reserve.sql");
const TOTAL: SqlStmt = crate::sql_stmt!("insurance.total", "sql/total.sql");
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
use chrono::{DateTime, FixedOffset, Months, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
type Time = DateTime<FixedOffset>;
type Reply = Result<Response, ApiError>;
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/insurance/v1/policies", get(list).post(enroll))
        .route("/insurance/v1/policies/{policy_no}", get(detail))
        .route("/insurance/v1/policies/{policy_no}/premiums/pay", post(pay))
        .route("/insurance/v1/policies/{policy_no}/claims", post(claim))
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
        status.canonical_reason().unwrap_or("Insurance error"),
    )
}
fn database(ctx: &RequestContext, e: DbError) -> ApiError {
    tracing::error!(request_id=%ctx.request_id,error=%e,"insurance database error");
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
    let policies = state
        .db
        .run_in(&stats, move |s| rows(s, &POLICIES, &[&who.customer_id]))
        .await
        .map_err(|e| database(&ctx, e))?;
    Ok(api::ok(&ctx, json!({"policies":policies})))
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
            let Some(policy) = rows(s, &POLICY, p)?.pop() else {
                return Ok(None);
            };
            Ok(Some(
                json!({"policy":policy,"insured_parties":rows(s,&INSURED_PARTIES,p)?,"bills":rows(s,&BILLS,p)?,"claims":rows(s,&CLAIMS,p)?}),
            ))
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
    product_code: String,
    monthly_premium: i64,
    coverage_limit: i64,
    term_months: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    insured_parties: Vec<InsuredPartyRequest>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InsuredPartyRequest {
    insured_name: String,
    relation_code: String,
    vehicle_no: Option<String>,
}
impl InsuredPartyRequest {
    fn valid(&self) -> bool {
        (1..=64).contains(&self.insured_name.trim().chars().count())
            && matches!(
                self.relation_code.as_str(),
                "SELF" | "SPOUSE" | "CHILD" | "PARENT" | "OTHER"
            )
            && self
                .vehicle_no
                .as_ref()
                .is_none_or(|v| (1..=20).contains(&v.trim().chars().count()))
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payment {
    idempotency_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    billing_seq: Option<i64>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    idempotency_key: String,
    claim_type: String,
    incident_date: NaiveDate,
    claim_amount: i64,
}
#[derive(Clone, Serialize, Deserialize)]
enum Action {
    Enroll(Enrollment),
    Premium(Payment),
    Claim(Claim),
}
fn digest(op: &str, customer: i64, policy: Option<i64>, key: &str) -> String {
    let tuple = match policy {
        Some(id) => json!(["insurance", op, customer, id, key]),
        None => json!(["insurance", op, customer, key]),
    };
    hex(&Sha256::digest(tuple.to_string()))
}
struct Prepared {
    is_retry: bool,
    key: String,
    no: String,
    reference: String,
    account: String,
    id: i64,
    seq: i64,
    term: i64,
    amount: i64,
    reason: Option<&'static str>,
    decided: Time,
}
enum Start {
    Run(Prepared),
    Replay(Value),
    Error(StatusCode),
}
type PolicyRow = (i64, String, String, i64, i64, i64, i64);
impl Action {
    fn key(&self) -> &str {
        match self {
            Self::Enroll(x) => &x.idempotency_key,
            Self::Premium(x) => &x.idempotency_key,
            Self::Claim(x) => &x.idempotency_key,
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
                        && matches!(
                            x.product_code.as_str(),
                            "LIFE" | "HEALTH" | "PROPERTY" | "AUTO" | "GUARANTEE"
                        )
                        && x.insured_parties.len() <= 5
                        && x.insured_parties.iter().all(InsuredPartyRequest::valid)
                        && (x.product_code != "AUTO"
                            || x.insured_parties.iter().any(|p| p.vehicle_no.is_some()))
                        && (10000..=5000000).contains(&x.monthly_premium)
                        && (1000000..=500000000).contains(&x.coverage_limit)
                        && (12..=120).contains(&x.term_months)
                }
                Self::Claim(x) => {
                    !x.claim_type.trim().is_empty()
                        && x.claim_type.chars().count() <= 24
                        && (1..=500000000).contains(&x.claim_amount)
                }
                Self::Premium(x) => x.billing_seq.is_none_or(|seq| seq >= 1),
            }
    }
    fn prepare(&self, s: &mut Session, c: i64, no: String, now: Time) -> Result<Start, DbError> {
        let body = json!(self).to_string();
        let mut p = match self {
            Self::Enroll(x) => {
                let key = digest("enroll", c, None, self.key());
                let saved = s.query_opt::<(String, Time, Option<String>)>(&OPERATION, &[&key])?;
                if let Some((prior, _, result)) = &saved {
                    if !matches_saved_intent(s, &key, prior, &body)? {
                        return Ok(Start::Error(StatusCode::CONFLICT));
                    }
                    if let Some(result) = result {
                        return Ok(Start::Replay(parse(result.clone())?));
                    }
                }
                let retry = i64::from(saved.is_some());
                let Some(id) = s.query_opt(&ACCOUNT, &[&c, &x.linked_account_no, &retry])? else {
                    return Ok(Start::Error(StatusCode::NOT_FOUND));
                };
                let no = format!("POL{}", &key[..16]);
                Prepared {
                    is_retry: false,
                    key,
                    reference: no.clone(),
                    no,
                    account: x.linked_account_no.clone(),
                    id,
                    seq: 1,
                    term: x.term_months.into(),
                    amount: x.monthly_premium,
                    reason: None,
                    decided: now,
                }
            }
            _ => {
                let Some((id, account, status, limit, total, premium, term)) =
                    s.query_opt::<PolicyRow>(&LOCK_POLICY, &[&c, &no])?
                else {
                    return Ok(Start::Error(StatusCode::NOT_FOUND));
                };
                let (op, amount, reason) = match self {
                    Self::Claim(x) => {
                        let (_, amount, reason) =
                            decide_claim(&status, limit, total, x.claim_amount);
                        ("claim", amount, reason)
                    }
                    _ => ("premium", premium, None),
                };
                let key = digest(op, c, Some(id), self.key());
                let reference = if op == "claim" {
                    format!("CLM{}", &key[..16])
                } else {
                    no.clone()
                };
                Prepared {
                    is_retry: false,
                    key,
                    no,
                    reference,
                    account,
                    id,
                    seq: 0,
                    term,
                    amount,
                    reason,
                    decided: now,
                }
            }
        };
        let saved = s.query_opt::<(String, Time, Option<String>)>(&OPERATION, &[&p.key])?;
        p.is_retry = saved.is_some();
        if let Some((prior, ts, result)) = &saved {
            if !matches_saved_intent(s, &p.key, prior, &body)? {
                return Ok(Start::Error(StatusCode::CONFLICT));
            }
            if let Some(result) = result {
                return Ok(Start::Replay(parse(result.clone())?));
            }
            p.decided = *ts;
        }
        if let Self::Premium(x) = self {
            let Some(seq) = s.query_row::<Option<i64>>(&DUE, &[&p.id, &x.billing_seq])? else {
                return Ok(Start::Error(StatusCode::CONFLICT));
            };
            p.seq = seq;
        }
        if saved.is_none() {
            if s.query_opt::<String>(&PENDING, &[&p.no])?.is_some() {
                return Ok(Start::Error(StatusCode::CONFLICT));
            }
            let stored = persist_intent(s, &p.key, &body, now)?;
            s.execute(&RESERVE, &[&p.key, &p.no, &stored, &now])?;
        }
        s.commit()?;
        Ok(Start::Run(p))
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
    let credit = matches!(action, Action::Claim(_));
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
                MovementReason::InsuranceClaimPayout
            } else {
                MovementReason::InsurancePremium
            },
            source_account_no: (!credit).then(|| p.account.clone()),
            target_account_no: credit.then(|| p.account.clone()),
            product_domain: "insurance".into(),
            product_ref: p.reference.clone(),
            idempotency_key: p.key.clone(),
            caller_kind: CallerKind::ProductService,
            caller_id: "insurance-service".into(),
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
    if matches!(action, Action::Enroll(_)) {
        s.query_row::<i64>(&LOCK_ACCOUNT, &[&c, &p.account])?;
    } else {
        s.query_row::<PolicyRow>(&LOCK_POLICY, &[&c, &p.no])?;
    }
    let (_, _, saved): (String, Time, Option<String>) = s.query_row(&OPERATION, &[&p.key])?;
    if let Some(saved) = saved {
        return parse(saved);
    }
    let settled = movement.as_ref().map(|r| r.occurred_at);
    let transfer = movement.as_ref().and_then(|r| r.transfer_id);
    let body = if closed_day_rejected
        || movement
            .as_ref()
            .is_some_and(|r| r.status == MovementStatus::Rejected)
    {
        json!({"movement_rejected":true})
    } else {
        match action {
            Action::Enroll(x) => {
                let opened =
                    settled.ok_or_else(|| DbError::Config("missing premium settlement".into()))?;
                let date = opened.date_naive();
                let later = |months| {
                    date.checked_add_months(Months::new(months))
                        .map(|d| d.to_string())
                        .ok_or_else(|| DbError::Config("unsupported policy date".into()))
                };
                s.execute(
                    &INSERT_POLICY,
                    &[
                        &p.no,
                        &BANK_CODE,
                        &c,
                        &p.id,
                        &p.account,
                        &x.product_code,
                        &p.amount,
                        &x.coverage_limit,
                        &p.term,
                        &x.idempotency_key,
                        &opened,
                        &later(x.term_months)?,
                    ],
                )?;
                for (seq, party) in (1_i64..).zip(&x.insured_parties) {
                    s.execute(
                        &INSERT_INSURED_PARTY,
                        &[
                            &seq,
                            &party.insured_name.trim(),
                            &party.relation_code,
                            &party.vehicle_no.as_deref().map(str::trim),
                            &p.no,
                        ],
                    )?;
                }
                s.execute(
                    &BILL,
                    &[
                        &1_i64,
                        &date.to_string(),
                        &"PAID",
                        &Some(p.key.as_str()),
                        &transfer,
                        &settled,
                        &p.no,
                    ],
                )?;
                s.execute(
                    &BILL,
                    &[
                        &2_i64,
                        &later(1)?,
                        &"DUE",
                        &None::<String>,
                        &None::<i64>,
                        &None::<Time>,
                        &p.no,
                    ],
                )?;
                json!({"policy_no":p.no,"institution_code":BANK_CODE,"opened_at":opened})
            }
            Action::Premium(_) => {
                s.execute(&PAY, &[&p.key, &transfer, &settled, &p.id, &p.seq])?;
                if p.seq < p.term {
                    s.execute(&NEXT, &[&p.id, &p.seq])?;
                }
                json!({"policy_no":p.no,"billing_seq":p.seq,"paid_at":settled})
            }
            Action::Claim(x) => {
                let status = if p.reason.is_none() {
                    "APPROVED"
                } else {
                    "REJECTED"
                };
                s.execute(
                    &CLAIM,
                    &[
                        &p.reference,
                        &p.id,
                        &c,
                        &x.claim_type,
                        &x.incident_date.to_string(),
                        &x.claim_amount,
                        &p.amount,
                        &status,
                        &p.reason,
                        &x.idempotency_key,
                        &transfer,
                        &p.decided,
                        &settled,
                    ],
                )?;
                if p.amount > 0 {
                    s.execute(&TOTAL, &[&p.amount, &p.id])?;
                }
                json!({"claim_no":p.reference,"status":status,"approved_amount":p.amount,"rejection_reason":p.reason,"claim_decided_at":p.decided,"bank_settled_at":settled})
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
async fn pay(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Payment>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Premium(x)).await
}
async fn claim(
    State(state): State<AppState>,
    ctx: RequestContext,
    Extension(stats): Extension<RequestStats>,
    who: AuthCustomer,
    BusinessTime(now): BusinessTime,
    Path(no): Path<String>,
    Json(x): Json<Claim>,
) -> Reply {
    process(state, ctx, stats, who, now, no, Action::Claim(x)).await
}

fn fragment_key(key: &str, index: usize) -> String {
    hex(&Sha256::digest(format!("insurance-intent:{key}:{index}")))
}
fn intent_fragments(mut remaining: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    while !remaining.is_empty() {
        let mut end = remaining.len().min(2000);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (part, rest) = remaining.split_at(end);
        parts.push(part);
        remaining = rest;
    }
    parts
}
fn persist_intent(s: &mut Session, key: &str, body: &str, now: Time) -> Result<String, DbError> {
    if body.len() <= 2000 {
        return Ok(body.to_owned());
    }
    let parts = intent_fragments(body);
    let count = parts.len();
    for (index, part) in parts.into_iter().enumerate() {
        s.execute(&SqlStmt {
            name: "insurance.intent_fragment",
            sql: "INSERT INTO insurance_operation (operation_key, request_body, decided_at, result) VALUES (:1, :2, :3, '{\"intent_fragment\":true}')",
        }, &[&fragment_key(key, index), &part, &now])?;
    }
    let value: Value = parse(body.to_owned())?;
    Ok(json!({"intent_parts":count,"Enroll":{"linked_account_no":value["Enroll"]["linked_account_no"]}}).to_string())
}
fn reload_intent(s: &mut Session, key: &str, stored: &str) -> Result<String, DbError> {
    let count = serde_json::from_str::<Value>(stored)
        .ok()
        .and_then(|v| v["intent_parts"].as_u64());
    let Some(count) = count else {
        return Ok(stored.to_owned());
    };
    if !(1..=32).contains(&count) {
        return Err(DbError::Config("invalid insurance intent fragments".into()));
    }
    let mut body = String::new();
    for index in 0..count {
        let part: String = s.query_row(&SqlStmt {
            name: "insurance.load_intent_fragment",
            sql: "SELECT request_body FROM insurance_operation WHERE operation_key=:1 AND result='{\"intent_fragment\":true}' AND policy_lock IS NULL",
        }, &[&fragment_key(key, index as usize)])?;
        body.push_str(&part);
    }
    Ok(body)
}
fn matches_saved_intent(
    s: &mut Session,
    key: &str,
    stored: &str,
    body: &str,
) -> Result<bool, DbError> {
    let prior = reload_intent(s, key, stored)?;
    Ok(prior == body || prior == hex(&Sha256::digest(body.as_bytes())))
}

pub fn pending_domain() -> crate::shared::pending_operations::Domain {
    crate::shared::pending_operations::Domain {
        name: "insurance",
        pending: SqlStmt {
            name: "insurance.operator_pending",
            sql: "SELECT operation_key, decided_at FROM insurance_operation WHERE result IS NULL",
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
        let saved = state.db.run_in(&stats, move |s| s.query_opt::<(String, String, Option<i64>, Time)>(&SqlStmt { name: "insurance.operator_intent", sql: "SELECT o.request_body, o.policy_lock, COALESCE(p.customer_id, a.customer_id), o.decided_at FROM insurance_operation o LEFT JOIN insurance_policy p ON p.policy_no=o.policy_lock LEFT JOIN account a ON a.account_no=JSON_VALUE(o.request_body, '$.Enroll.linked_account_no') WHERE o.operation_key=:1 AND o.result IS NULL" }, &[&saved_key])).await.map_err(|e| database(&ctx, e))?;
        let Some((body, no, Some(customer), decided)) = saved else {
            return Err(crate::shared::pending_operations::conflict(&ctx));
        };
        let intent_key = key.clone();
        let body = state
            .db
            .run_in(&stats, move |s| reload_intent(s, &intent_key, &body))
            .await
            .map_err(|e| database(&ctx, e))?;
        let action: Action = serde_json::from_str(&body)
            .map_err(|_| crate::shared::pending_operations::conflict(&ctx))?;
        let movement = product_movement::lookup(
            &state,
            &stats,
            &ctx.request_id,
            "insurance",
            "insurance-service",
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
    use super::{decide_claim, digest};
    #[test]
    fn enrollment_intent_round_trips_with_unicode_parties() {
        let value = serde_json::json!({"Enroll":{
            "idempotency_key":"recovery", "linked_account_no":"123456",
            "product_code":"AUTO", "monthly_premium":10000,
            "coverage_limit":1000000, "term_months":12,
            "insured_parties": (0..5).map(|_| serde_json::json!({
                "insured_name":"가".repeat(64), "relation_code":"SELF",
                "vehicle_no":"나".repeat(20)
            })).collect::<Vec<_>>()
        }});
        let action: super::Action = serde_json::from_value(value.clone()).unwrap();
        assert!(action.valid());
        let body = serde_json::to_string(&action).unwrap();
        let parts = super::intent_fragments(&body);
        assert_eq!(parts.concat(), body);
        assert!(parts.iter().all(|part| part.len() <= 2000));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&parts.concat()).unwrap(),
            value
        );
        let large = "가".repeat(2000);
        let parts = super::intent_fragments(&large);
        assert!(parts.len() > 1);
        assert_eq!(parts.concat(), large);
        assert!(parts.iter().all(|part| part.len() <= 2000));
        assert_ne!(super::fragment_key("key", 0), super::fragment_key("key", 1));
        assert_ne!(
            super::fragment_key("key", 0),
            super::fragment_key("other", 0)
        );
        assert!(serde_json::from_str::<super::Action>(&"a".repeat(64)).is_err());
    }

    #[test]
    fn movement_keys_scope_customer_policy_and_operation() {
        let key = digest("premium", 1, Some(2), "abc");
        assert_eq!(key, digest("premium", 1, Some(2), "abc"));
        assert_eq!(key.len(), 64);
        for other in [
            digest("premium", 2, Some(2), "abc"),
            digest("premium", 1, Some(1), "abc"),
            digest("claim", 1, Some(2), "abc"),
            digest("enroll", 1, None, "abc"),
        ] {
            assert_ne!(key, other);
        }
    }

    #[test]
    fn active_policy_uses_remaining_coverage() {
        assert_eq!(decide_claim("ACTIVE", 100, 20, 60), (true, 60, None));
        assert_eq!(decide_claim("ACTIVE", 100, 20, 80), (true, 80, None));
        assert_eq!(
            decide_claim("ACTIVE", 100, 20, 81),
            (false, 0, Some("COVERAGE_LIMIT_EXCEEDED"))
        );
    }

    #[test]
    fn closed_policy_rejects_claim() {
        assert_eq!(
            decide_claim("CLOSED", 100, 20, 10),
            (false, 0, Some("POLICY_NOT_ACTIVE"))
        );
    }
}
