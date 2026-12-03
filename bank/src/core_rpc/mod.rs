pub mod movements;

use axum::Extension;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::{StatusCode, request::Parts};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::app::AppState;
use crate::features::accounts::core::{
    self, AccountBalance, CustomerAccounts, HistoryPage, HistoryRead,
};
use crate::features::internal::{ClockAdvance, ClockSet, clock_error};
use crate::features::{atm, cards, deposits, inbound, loans, payees, transfers};
use crate::shared::api::{self, ApiError};
use crate::shared::auth::PendingTouch;
use crate::shared::clock::business_date;
use crate::shared::context::{Listener, RequestContext};
use crate::shared::db::{DbError, StatementStats};
use crate::shared::telemetry::RequestStats;
use axum::response::{IntoResponse, Response};

const CORE_TOKEN_HEADER: &str = "x-core-token";
const REQUEST_ID_HEADER: &str = "x-request-id";

const MOVEMENTS_PATH: &str = "/core/v1/movements";
const COMPLETED_PATH: &str = "/core/v1/requests/completed";
const SELECT_COMPLETED: crate::shared::db::SqlStmt =
    crate::sql_stmt!("core.select_completed", "sql/select_completed.sql");

const LIST_PATH: &str = "/core/v1/accounts/list";
const BALANCE_PATH: &str = "/core/v1/accounts/balance";
const HISTORY_PATH: &str = "/core/v1/accounts/history";

const TRANSFERS_EXECUTE_PATH: &str = "/core/v1/transfers/execute";
const TRANSFERS_RESULTS_PATH: &str = "/core/v1/transfers/results";
const PAYEES_INQUIRE_PATH: &str = "/core/v1/payees/inquire";
const PAYEES_REGISTER_PATH: &str = "/core/v1/payees/register";
const PAYEES_LIST_PATH: &str = "/core/v1/payees/list";
const PAYEES_DELETE_PATH: &str = "/core/v1/payees/delete";
const DEPOSITS_PRODUCTS_PATH: &str = "/core/v1/deposits/products";
const DEPOSITS_DETAIL_PATH: &str = "/core/v1/deposits/detail";
const DEPOSITS_IDENTITY_PATH: &str = "/core/v1/deposits/identity";
const DEPOSITS_EXECUTE_PATH: &str = "/core/v1/deposits/execute";
const LOANS_DETAIL_PATH: &str = "/core/v1/loans/detail";
const LOANS_EXECUTE_PATH: &str = "/core/v1/loans/execute";

const ATM_BALANCE_PATH: &str = "/core/v1/atm/balance";

const ATM_CASH_PATH: &str = "/core/v1/atm/cash";

const CARDS_PAYMENTS_PATH: &str = "/core/v1/cards/payments";

const INBOUND_DEPOSITS_PATH: &str = "/core/v1/inbound/deposits";

struct Pending {
    sender: watch::Sender<Option<bool>>,
    count: usize,
    committed: bool,
}

#[derive(Default)]
struct TrackerState {
    active: HashMap<String, Pending>,
    recent: HashSet<String>,
    order: VecDeque<String>,
}

#[derive(Default)]
struct RequestTracker(Mutex<TrackerState>);

struct Tracked {
    tracker: Arc<RequestTracker>,
    id: String,
    committed: bool,
}

impl RequestTracker {
    fn register(self: &Arc<Self>, id: String) -> Tracked {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = state.active.entry(id.clone()).or_insert_with(|| Pending {
            sender: watch::channel(None).0,
            count: 0,
            committed: false,
        });
        pending.count += 1;
        Tracked {
            tracker: self.clone(),
            id,
            committed: false,
        }
    }

    async fn wait_completed(&self, id: &str, slice: Duration) -> CompletedResponse {
        let mut rx = {
            let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match state.active.get(id) {
                Some(pending) => pending.sender.subscribe(),
                None => {
                    return CompletedResponse {
                        committed: state.recent.contains(id),
                        in_flight: false,
                    };
                }
            }
        };
        match tokio::time::timeout(slice, rx.wait_for(Option::is_some)).await {
            Ok(result) => CompletedResponse {
                committed: result.ok().and_then(|v| *v).unwrap_or(false),
                in_flight: false,
            },
            Err(_) => CompletedResponse {
                committed: false,
                in_flight: true,
            },
        }
    }
}

impl Tracked {
    fn response<T>(mut self, outcome: T, stats: &RequestStats) -> Json<RpcResponse<T>> {
        let response = RpcResponse::new(outcome, stats);
        self.committed = response.completion_committed;
        Json(response)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        let mut state = self.tracker.0.lock().unwrap_or_else(|e| e.into_inner());
        if self.committed && state.recent.insert(self.id.clone()) {
            state.order.push_back(self.id.clone());
            if state.order.len() > 4096
                && let Some(old) = state.order.pop_front()
            {
                state.recent.remove(&old);
            }
        }
        let recent = state.recent.contains(&self.id);
        if let Some(pending) = state.active.get_mut(&self.id) {
            pending.count -= 1;
            pending.committed |= self.committed;
            if pending.count == 0 {
                pending
                    .sender
                    .send_replace(Some(pending.committed || recent));
                state.active.remove(&self.id);
            }
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/core/v1/healthz", get(healthz))
        .route("/core/v1/clock/set", post(clock_set))
        .route("/core/v1/clock/advance", post(clock_advance))
        .route("/core/v1/clock/live", post(clock_go_live))
        .route(ATM_BALANCE_PATH, post(atm_balance))
        .route(ATM_CASH_PATH, post(atm_cash))
        .route(CARDS_PAYMENTS_PATH, post(cards_payments))
        .route(INBOUND_DEPOSITS_PATH, post(inbound_deposits))
        .route(MOVEMENTS_PATH, post(post_movement))
        .route("/core/v1/movements/{key}", get(get_movement))
        .route(COMPLETED_PATH, post(completed))
        .route(LIST_PATH, post(list))
        .route(BALANCE_PATH, post(balance))
        .route(HISTORY_PATH, post(history))
        .route(TRANSFERS_EXECUTE_PATH, post(execute_transfer))
        .route(TRANSFERS_RESULTS_PATH, post(read_transfer_results))
        .route(PAYEES_INQUIRE_PATH, post(inquire_recipient))
        .route(PAYEES_REGISTER_PATH, post(register_payee))
        .route(PAYEES_LIST_PATH, post(list_payees))
        .route(PAYEES_DELETE_PATH, post(delete_payee))
        .route(DEPOSITS_PRODUCTS_PATH, post(read_deposit_products))
        .route(DEPOSITS_DETAIL_PATH, post(read_deposit_detail))
        .route(DEPOSITS_IDENTITY_PATH, post(read_deposit_identity))
        .route(DEPOSITS_EXECUTE_PATH, post(execute_deposit))
        .route(LOANS_DETAIL_PATH, post(read_loan_detail))
        .route(LOANS_EXECUTE_PATH, post(execute_loan))
        .layer(Extension(Arc::new(
            std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY").ok(),
        )))
        .layer(Extension(Arc::new(RequestTracker::default())))
}

struct CoreToken;

impl FromRequestParts<AppState> for CoreToken {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, StatusCode> {
        let token = parts
            .headers
            .get(CORE_TOKEN_HEADER)
            .and_then(|value| value.to_str().ok());
        let Some(expected) = state.core_rpc_token.as_deref().filter(|t| !t.is_empty()) else {
            return Err(StatusCode::UNAUTHORIZED);
        };
        if token == Some(expected) {
            Ok(Self)
        } else {
            Err(StatusCode::UNAUTHORIZED)
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ListRequest {
    customer_id: i64,
}

#[derive(Serialize, Deserialize)]
struct BalanceRequest {
    customer_id: i64,
    fintech_use_num: String,
}

#[derive(Serialize, Deserialize)]
struct TransferResultsRequest {
    customer_id: i64,
    org_bank_tran_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct RecipientRequest {
    bank_code: String,
    account_num: String,
}

#[derive(Serialize, Deserialize)]
struct ProductAccountRequest {
    id: i64,
    customer_id: i64,
}

#[derive(Serialize, Deserialize)]
struct MutationRequest<T> {
    command: T,
    touch: Option<SessionTouch>,
    endpoint: Option<String>,
    method: Option<String>,
    elapsed: Option<Duration>,
}

#[derive(Serialize, Deserialize)]
struct SessionTouch {
    token_hash: String,
    session_id: String,
    now: DateTime<FixedOffset>,
}

impl<T> MutationRequest<T> {
    fn new(command: T, stats: &RequestStats) -> Self {
        let stats = stats.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            command,
            touch: stats.pending_touch.as_ref().map(|touch| SessionTouch {
                token_hash: touch.token_hash.clone(),
                session_id: touch.session_id.clone(),
                now: touch.now,
            }),
            endpoint: stats.outcome_endpoint.clone(),
            method: stats.outcome_method.clone(),
            elapsed: stats.outcome_arrival.map(|arrival| arrival.elapsed()),
        }
    }

    fn into_parts(self) -> (T, RequestStats) {
        let stats = StatementStats {
            pending_touch: self
                .touch
                .map(|touch| PendingTouch::detached(touch.token_hash, touch.session_id, touch.now)),
            outcome_endpoint: self.endpoint,
            outcome_method: self.method,
            outcome_arrival: self
                .elapsed
                .and_then(|elapsed| Instant::now().checked_sub(elapsed)),
            ..StatementStats::default()
        };
        (self.command, Arc::new(Mutex::new(stats)))
    }
}

#[derive(Serialize, Deserialize)]
struct RpcResponse<T> {
    outcome: T,
    statement_count: u32,
    slowest_statement: Option<String>,
    slowest_nanos: Option<u64>,
    completion_committed: bool,
}

impl<T> RpcResponse<T> {
    fn new(outcome: T, stats: &RequestStats) -> Self {
        let stats = stats.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            outcome,
            statement_count: stats.count,
            slowest_statement: stats.slowest.as_ref().map(|(name, _)| name.to_string()),
            slowest_nanos: stats
                .slowest
                .as_ref()
                .map(|(_, d)| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
            completion_committed: stats.completion_committed,
        }
    }

    fn into_outcome(self, stats: &RequestStats) -> T {
        stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(&StatementStats {
                count: self.statement_count,
                slowest: self
                    .slowest_statement
                    .zip(self.slowest_nanos)
                    .map(|(name, nanos)| {
                        (std::borrow::Cow::Owned(name), Duration::from_nanos(nanos))
                    }),
                completion_committed: self.completion_committed,
                ..StatementStats::default()
            });
        self.outcome
    }
}

fn db_status(error: DbError) -> StatusCode {
    match error {
        DbError::Busy => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn money_db_status(error: DbError) -> StatusCode {
    if matches!(error.ora_code(), Some(60 | 30006 | 1653 | 1654 | 1691)) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        db_status(error)
    }
}

#[derive(Serialize, Deserialize)]
struct CompletedRequest {
    request_id: String,
}

#[derive(Serialize, Deserialize)]
struct CompletedResponse {
    #[serde(default)]
    in_flight: bool,
    committed: bool,
}

async fn completed(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<CompletedRequest>,
) -> Result<Json<CompletedResponse>, RpcFailure> {
    let status = tracker
        .wait_completed(&request.request_id, Duration::from_secs(5))
        .await;
    if status.committed || status.in_flight {
        return Ok(Json(status));
    }
    let stats = RequestStats::default();
    let row = state
        .db
        .run_in(&stats, move |s| {
            s.query_opt::<i64>(&SELECT_COMPLETED, &[&request.request_id])
        })
        .await
        .map_err(|error| RpcFailure::db(db_status(error), &stats))?;
    Ok(Json(CompletedResponse {
        committed: row.is_some(),
        in_flight: false,
    }))
}

async fn clock_set(
    _: CoreToken,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ClockSet>,
) -> Result<Response, ApiError> {
    let ctx = RequestContext::from_headers(Listener::Generator, &headers, None);
    let clock = state
        .clock
        .set(body.business_time)
        .await
        .map_err(|e| clock_error(&ctx, e))?;
    Ok(api::ok(&ctx, clock))
}

async fn clock_advance(
    _: CoreToken,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ClockAdvance>,
) -> Result<Response, ApiError> {
    let ctx = RequestContext::from_headers(Listener::Generator, &headers, None);
    let clock = state
        .clock
        .advance(body.seconds)
        .await
        .map_err(|e| clock_error(&ctx, e))?;
    Ok(api::ok(&ctx, clock))
}

async fn clock_go_live(
    _: CoreToken,
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    let ctx = RequestContext::from_headers(Listener::Generator, &headers, None);
    let clock = state
        .clock
        .go_live()
        .await
        .map_err(|e| clock_error(&ctx, e))?;
    Ok(api::ok(&ctx, clock))
}

async fn healthz(_: CoreToken) -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn tracked_admission<T>(
    tracker: &Arc<RequestTracker>,
    command: &Value,
    admission: impl std::future::Future<Output = Result<T, StatusCode>>,
) -> Result<(Tracked, T), StatusCode> {
    let id = command
        .pointer("/ctx/request_id")
        .and_then(Value::as_str)
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let guard = tracker.register(id.to_owned());
    Ok((guard, admission.await?))
}

fn admitted_command<T: DeserializeOwned>(
    request: MutationRequest<Value>,
    rolled_through: chrono::NaiveDate,
) -> Result<(T, RequestStats), StatusCode> {
    #[derive(Deserialize)]
    struct Timestamp {
        now: DateTime<FixedOffset>,
    }

    let (command, stats) = request.into_parts();
    let timestamp =
        Timestamp::deserialize(&command).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let command = serde_json::from_value(command).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    if business_date(timestamp.now) <= rolled_through {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok((command, stats))
}

const CLOSED_DAY_HEADER: &str = "x-core-closed-day";
struct RpcFailure(StatusCode, Option<RpcResponse<()>>, bool);
impl RpcFailure {
    fn db(status: StatusCode, stats: &RequestStats) -> Self {
        Self(status, Some(RpcResponse::new((), stats)), false)
    }
}
impl From<StatusCode> for RpcFailure {
    fn from(status: StatusCode) -> Self {
        Self(status, None, false)
    }
}
impl IntoResponse for RpcFailure {
    fn into_response(self) -> Response {
        let mut response = match self.1 {
            Some(stats) => (self.0, Json(stats)).into_response(),
            None => self.0.into_response(),
        };
        if self.2 {
            response
                .headers_mut()
                .insert(CLOSED_DAY_HEADER, axum::http::HeaderValue::from_static("1"));
        }
        response
    }
}

async fn list(
    _: CoreToken,
    State(state): State<AppState>,
    Json(req): Json<ListRequest>,
) -> Result<Json<RpcResponse<CustomerAccounts>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    core::read_customer_accounts(&state.db, &stats, req.customer_id)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn balance(
    _: CoreToken,
    State(state): State<AppState>,
    Json(req): Json<BalanceRequest>,
) -> Result<Json<RpcResponse<Option<AccountBalance>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    core::read_balance(&state.db, &stats, req.customer_id, &req.fintech_use_num)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn history(
    _: CoreToken,
    State(state): State<AppState>,
    Json(read): Json<HistoryRead>,
) -> Result<Json<RpcResponse<Option<HistoryPage>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    core::read_history(&state.db, &stats, read)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn execute_transfer(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<transfers::core::TransferAttempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (command, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        transfers::core::execute_transfer(&state.db, &stats, command)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn read_transfer_results(
    _: CoreToken,
    State(state): State<AppState>,
    Json(TransferResultsRequest {
        customer_id,
        org_bank_tran_ids,
    }): Json<TransferResultsRequest>,
) -> Result<Json<RpcResponse<Vec<transfers::core::TransferResultRecord>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    transfers::core::read_results(&state.db, &stats, customer_id, org_bank_tran_ids)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
}

async fn inquire_recipient(
    _: CoreToken,
    State(state): State<AppState>,
    Json(RecipientRequest {
        bank_code,
        account_num,
    }): Json<RecipientRequest>,
) -> Result<Json<RpcResponse<Result<String, payees::core::RecipientRejection>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    payees::core::inquire_recipient(&state.db, &stats, bank_code, account_num)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn register_payee(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<payees::core::RegisterPayeeOutcome>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (command, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        payees::core::register_payee(&state.db, &stats, command)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn list_payees(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ListRequest { customer_id }): Json<ListRequest>,
) -> Result<Json<RpcResponse<Vec<payees::core::PayeeRecord>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    payees::core::list_payees(&state.db, &stats, customer_id)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn delete_payee(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<bool>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (command, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        payees::core::delete_payee(&state.db, &stats, command)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn read_deposit_products(
    _: CoreToken,
    State(state): State<AppState>,
) -> Result<Json<RpcResponse<Vec<deposits::core::ProductCatalogItem>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    deposits::core::read_products(&state.db, &stats)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
}

async fn read_deposit_detail(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<RpcResponse<Option<deposits::core::DepositDetail>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    deposits::core::read_detail(&state.db, &stats, id, customer_id)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
}

async fn read_deposit_identity(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<RpcResponse<Option<deposits::core::Identity>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    deposits::core::read_identity(&state.db, &stats, id, customer_id)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
}

async fn execute_deposit(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<deposits::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        deposits::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn read_loan_detail(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<RpcResponse<Option<loans::core::LoanDetail>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    loans::core::read_detail(&state.db, &stats, id, customer_id)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
}

async fn execute_loan(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<loans::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        loans::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn atm_balance(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<atm::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command::<atm::core::Plan>(request, ticket.rolled_through)?;
    if plan.is_cash() {
        return Err(StatusCode::UNPROCESSABLE_ENTITY.into());
    }
    tokio::spawn(async move {
        let _ticket = ticket;
        atm::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn atm_cash(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<atm::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command::<atm::core::Plan>(request, ticket.rolled_through)?;
    if !plan.is_cash() {
        return Err(StatusCode::UNPROCESSABLE_ENTITY.into());
    }
    tokio::spawn(async move {
        let _ticket = ticket;
        atm::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn cards_payments(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<cards::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        cards::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn inbound_deposits(
    _: CoreToken,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<inbound::core::Attempt>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (plan, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        inbound::core::execute(&state.db, &stats, plan)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MovementQuery {
    dot_key: Option<String>,
    product_domain: String,
    caller_id: String,
}

const PRODUCT_TOKEN_HEADER: &str = "x-core-product-token";

pub fn product_token(signing_key: &str, product_domain: &str, caller_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut key = [0u8; 64];
    let secret = signing_key.as_bytes();
    if secret.len() > key.len() {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let inner = Sha256::new()
        .chain_update(key.map(|b| b ^ 0x36))
        .chain_update((product_domain.len() as u64).to_be_bytes())
        .chain_update(product_domain)
        .chain_update(caller_id)
        .finalize();
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(key.map(|b| b ^ 0x5c))
            .chain_update(inner)
            .finalize()
    )
}

fn verify_product(
    signing_key: Option<&str>,
    headers: &axum::http::HeaderMap,
    domain: &str,
    caller: &str,
) -> Result<(), StatusCode> {
    use argon2::password_hash::Output;
    let signing_key = signing_key
        .filter(|key| !key.trim().is_empty())
        .ok_or(StatusCode::FORBIDDEN)?;
    let expected = product_token(signing_key, domain, caller);
    let supplied = headers
        .get(PRODUCT_TOKEN_HEADER)
        .and_then(|v| Output::new(v.as_bytes()).ok());
    let expected =
        Output::new(expected.as_bytes()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if supplied.as_ref() == Some(&expected) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

async fn post_movement(
    _: CoreToken,
    Extension(signing_key): Extension<Arc<Option<String>>>,
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<movements::MovementResponse>>, RpcFailure> {
    let field = |name: &str| {
        request
            .command
            .get(name)
            .and_then(Value::as_str)
            .ok_or(StatusCode::FORBIDDEN)
    };
    verify_product(
        signing_key.as_deref(),
        &headers,
        field("product_domain")?,
        field("caller_id")?,
    )?;
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (command, stats) = admitted_command(request, ticket.rolled_through)
        .map_err(|status| RpcFailure(status, None, status == StatusCode::SERVICE_UNAVAILABLE))?;
    tokio::spawn(async move {
        let _ticket = ticket;
        match movements::execute(&state.db, &stats, command).await {
            Ok(response) => Ok(guard.response(response, &stats)),
            Err(movements::MovementError::Invalid) => Err(StatusCode::BAD_REQUEST.into()),
            Err(movements::MovementError::Conflict) => {
                Err(RpcFailure::db(StatusCode::CONFLICT, &stats))
            }
            Err(movements::MovementError::Db(error)) => {
                Err(RpcFailure::db(money_db_status(error), &stats))
            }
        }
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn get_movement(
    _: CoreToken,
    Extension(signing_key): Extension<Arc<Option<String>>>,
    headers: axum::http::HeaderMap,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(query): Query<MovementQuery>,
) -> Result<Json<RpcResponse<movements::MovementRecord>>, RpcFailure> {
    verify_product(
        signing_key.as_deref(),
        &headers,
        &query.product_domain,
        &query.caller_id,
    )?;
    let key = match query.dot_key {
        Some(dot) if key == "_" && matches!(dot.as_str(), "." | "..") => dot,
        Some(_) => return Err(StatusCode::BAD_REQUEST.into()),
        None => key,
    };
    let scope = movements::validated_scope(&query.product_domain, &query.caller_id, &key)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    let record = movements::lookup(&state.db, &stats, scope, key)
        .await
        .map_err(|error| RpcFailure::db(db_status(error), &stats))?
        .ok_or_else(|| RpcFailure::db(StatusCode::NOT_FOUND, &stats))?;
    Ok(Json(RpcResponse::new(record, &stats)))
}

#[derive(Debug)]
pub enum CoreMovementRpcError {
    Invalid,
    Conflict,
    ClosedBusinessDay,
    Busy,
    Unauthorized,
    Config(String),
    Transport(String),
}
impl CoreMovementRpcError {
    fn transport(error: reqwest::Error) -> Self {
        if error.is_timeout() || error.is_connect() {
            Self::Busy
        } else if error.is_builder() {
            Self::Config(error.without_url().to_string())
        } else {
            Self::Transport(error.without_url().to_string())
        }
    }
    fn status(status: StatusCode, closed: bool) -> Self {
        match status.as_u16() {
            400 | 422 => Self::Invalid,
            409 => Self::Conflict,
            401 | 403 => Self::Unauthorized,
            503 if closed => Self::ClosedBusinessDay,
            503 => Self::Busy,
            _ => Self::Config(format!("Core RPC returned {status}")),
        }
    }
}
#[derive(Clone)]
pub struct CoreClient {
    client: reqwest::Client,
    base_url: String,
    token: String,
    product_token_override: Option<String>,
}

impl CoreClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, DbError> {
        let token = token.into();
        if token.is_empty() {
            return Err(DbError::Config("core rpc token must not be empty".into()));
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(transport_error)?;
        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            token,
            product_token_override: None,
        })
    }

    fn with_product_token(&self, token: String) -> Self {
        Self {
            product_token_override: Some(token),
            ..self.clone()
        }
    }

    pub async fn post_movement(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: &movements::MovementCommand,
        product_token: &str,
    ) -> Result<movements::MovementResponse, DbError> {
        self.with_product_token(product_token.to_owned())
            .mutate(MOVEMENTS_PATH, request_id, stats, command)
            .await
    }

    pub async fn post_movement_typed(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: &movements::MovementCommand,
        product_token: &str,
    ) -> Result<movements::MovementResponse, CoreMovementRpcError> {
        let response = self
            .client
            .post(format!("{}{MOVEMENTS_PATH}", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .header(PRODUCT_TOKEN_HEADER, product_token)
            .json(&MutationRequest::new(command, stats))
            .send()
            .await
            .map_err(CoreMovementRpcError::transport)?;
        let status = response.status();
        if status.is_success() {
            let body = response
                .bytes()
                .await
                .map_err(CoreMovementRpcError::transport)?;
            let decoded: RpcResponse<movements::MovementResponse> =
                serde_json::from_slice(&body)
                    .map_err(|error| CoreMovementRpcError::Config(error.to_string()))?;
            return Ok(decoded.into_outcome(stats));
        }
        let closed = response
            .headers()
            .get(CLOSED_DAY_HEADER)
            .is_some_and(|value| value == "1");
        if let Ok(body) = response.json::<RpcResponse<()>>().await {
            body.into_outcome(stats);
        }
        Err(CoreMovementRpcError::status(status, closed))
    }
    pub async fn get_movement(
        &self,
        request_id: &str,
        stats: &RequestStats,
        product_domain: &str,
        caller_id: &str,
        key: &str,
        product_token: &str,
    ) -> Result<Option<movements::MovementRecord>, DbError> {
        let mut url = reqwest::Url::parse(&format!("{}{MOVEMENTS_PATH}", self.base_url))
            .map_err(|error| DbError::Config(error.to_string()))?;
        let is_dot_key = matches!(key, "." | "..");
        url.path_segments_mut()
            .map_err(|_| DbError::Config("invalid Core RPC base URL".into()))?
            .push(if is_dot_key { "_" } else { key });
        if is_dot_key {
            url.query_pairs_mut().append_pair("dot_key", key);
        }
        url.query_pairs_mut()
            .append_pair("product_domain", product_domain)
            .append_pair("caller_id", caller_id);
        let response = self
            .client
            .get(url)
            .header(PRODUCT_TOKEN_HEADER, product_token)
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .send()
            .await
            .map_err(transport_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            response
                .json::<RpcResponse<()>>()
                .await
                .map_err(transport_error)?
                .into_outcome(stats);
            return Ok(None);
        }
        let record: RpcResponse<movements::MovementRecord> = Self::decode(response, stats).await?;
        Ok(Some(record.into_outcome(stats)))
    }

    pub(crate) async fn clock_set(
        &self,
        request_id: &str,
        body: &ClockSet,
    ) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/set", request_id, body)
            .await
    }
    pub(crate) async fn clock_advance(
        &self,
        request_id: &str,
        body: &ClockAdvance,
    ) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/advance", request_id, body)
            .await
    }
    pub(crate) async fn clock_go_live(&self, request_id: &str) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/live", request_id, &())
            .await
    }
    pub async fn healthz(&self) -> Result<(), DbError> {
        let status = self
            .client
            .get(format!("{}/core/v1/healthz", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .send()
            .await
            .map_err(transport_error)?
            .status();
        if status.is_success() {
            Ok(())
        } else if status == StatusCode::SERVICE_UNAVAILABLE {
            Err(DbError::Busy)
        } else {
            Err(DbError::Config(format!(
                "Core health check returned {status}"
            )))
        }
    }

    pub(crate) async fn read_customer_accounts(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
    ) -> Result<CustomerAccounts, DbError> {
        self.read(LIST_PATH, request_id, stats, &ListRequest { customer_id })
            .await
    }

    pub(crate) async fn read_balance(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
        fintech_use_num: &str,
    ) -> Result<Option<AccountBalance>, DbError> {
        let request = BalanceRequest {
            customer_id,
            fintech_use_num: fintech_use_num.to_owned(),
        };
        self.read(BALANCE_PATH, request_id, stats, &request).await
    }

    pub(crate) async fn read_history(
        &self,
        request_id: &str,
        stats: &RequestStats,
        read: HistoryRead,
    ) -> Result<Option<HistoryPage>, DbError> {
        self.read(HISTORY_PATH, request_id, stats, &read).await
    }

    pub(crate) async fn execute_transfer(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: transfers::core::TransferCommand,
    ) -> Result<transfers::core::TransferAttempt, DbError> {
        self.mutate(TRANSFERS_EXECUTE_PATH, request_id, stats, command)
            .await
    }

    pub(crate) async fn read_transfer_results(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> Result<Vec<transfers::core::TransferResultRecord>, DbError> {
        self.read(
            TRANSFERS_RESULTS_PATH,
            request_id,
            stats,
            &TransferResultsRequest {
                customer_id,
                org_bank_tran_ids,
            },
        )
        .await
    }

    pub(crate) async fn inquire_recipient(
        &self,
        request_id: &str,
        stats: &RequestStats,
        bank_code: String,
        account_num: String,
    ) -> Result<Result<String, payees::core::RecipientRejection>, DbError> {
        self.read(
            PAYEES_INQUIRE_PATH,
            request_id,
            stats,
            &RecipientRequest {
                bank_code,
                account_num,
            },
        )
        .await
    }

    pub(crate) async fn register_payee(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: payees::core::RegisterPayeeCommand,
    ) -> Result<payees::core::RegisterPayeeOutcome, DbError> {
        self.mutate(PAYEES_REGISTER_PATH, request_id, stats, command)
            .await
    }

    pub(crate) async fn list_payees(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
    ) -> Result<Vec<payees::core::PayeeRecord>, DbError> {
        self.read(
            PAYEES_LIST_PATH,
            request_id,
            stats,
            &ListRequest { customer_id },
        )
        .await
    }

    pub(crate) async fn delete_payee(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: payees::core::DeletePayeeCommand,
    ) -> Result<bool, DbError> {
        self.mutate(PAYEES_DELETE_PATH, request_id, stats, command)
            .await
    }

    pub(crate) async fn read_deposit_products(
        &self,
        request_id: &str,
        stats: &RequestStats,
    ) -> Result<Vec<deposits::core::ProductCatalogItem>, DbError> {
        self.read(DEPOSITS_PRODUCTS_PATH, request_id, stats, &())
            .await
    }

    pub(crate) async fn read_deposit_detail(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::core::DepositDetail>, DbError> {
        self.read(
            DEPOSITS_DETAIL_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub(crate) async fn read_deposit_identity(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::core::Identity>, DbError> {
        self.read(
            DEPOSITS_IDENTITY_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub(crate) async fn execute_deposit(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: deposits::core::Plan,
    ) -> Result<deposits::core::Attempt, DbError> {
        self.mutate(DEPOSITS_EXECUTE_PATH, request_id, stats, plan)
            .await
    }

    pub(crate) async fn read_loan_detail(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<loans::core::LoanDetail>, DbError> {
        self.read(
            LOANS_DETAIL_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub(crate) async fn execute_loan(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: loans::core::Plan,
    ) -> Result<loans::core::Attempt, DbError> {
        self.mutate(LOANS_EXECUTE_PATH, request_id, stats, plan)
            .await
    }

    pub(crate) async fn atm_balance(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &atm::core::Plan,
    ) -> Result<atm::core::Attempt, DbError> {
        self.mutate(ATM_BALANCE_PATH, request_id, stats, plan).await
    }

    pub(crate) async fn atm_cash(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &atm::core::Plan,
    ) -> Result<atm::core::Attempt, DbError> {
        self.mutate(ATM_CASH_PATH, request_id, stats, plan).await
    }

    pub(crate) async fn cards_payments(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &cards::core::Plan,
    ) -> Result<cards::core::Attempt, DbError> {
        self.mutate(CARDS_PAYMENTS_PATH, request_id, stats, plan)
            .await
    }

    pub(crate) async fn inbound_deposits(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &inbound::core::Plan,
    ) -> Result<inbound::core::Attempt, DbError> {
        self.mutate(INBOUND_DEPOSITS_PATH, request_id, stats, plan)
            .await
    }

    async fn read<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        stats: &RequestStats,
        request: &T,
    ) -> Result<R, DbError> {
        let response: RpcResponse<R> = self.post(path, request_id, request, stats).await?;
        Ok(response.into_outcome(stats))
    }

    async fn check_completion_committed(
        &self,
        request_id: &str,
        stats: &RequestStats,
    ) -> Result<bool, DbError> {
        loop {
            let response: CompletedResponse = self
                .post(
                    COMPLETED_PATH,
                    request_id,
                    &CompletedRequest {
                        request_id: request_id.to_owned(),
                    },
                    stats,
                )
                .await?;
            if !response.in_flight {
                return Ok(response.committed);
            }
        }
    }

    async fn mutate<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        stats: &RequestStats,
        command: T,
    ) -> Result<R, DbError> {
        let request = MutationRequest::new(command, stats);
        match self
            .post::<_, RpcResponse<R>>(path, request_id, &request, stats)
            .await
        {
            Ok(response) => Ok(response.into_outcome(stats)),
            Err(err) => {
                if !matches!(
                    self.check_completion_committed(request_id, stats).await,
                    Ok(false)
                ) {
                    stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .merge(&StatementStats {
                            completion_committed: true,
                            ..StatementStats::default()
                        });
                }
                Err(err)
            }
        }
    }

    async fn clock_request<T: Serialize>(
        &self,
        path: &str,
        request_id: &str,
        body: &T,
    ) -> Result<Response, DbError> {
        let response = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .json(body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = response.status();
        let body: Value = response.json().await.map_err(transport_error)?;
        let metadata = crate::shared::outcome::ResponseMetadata {
            rsp_code: body["rsp_code"].as_str().map(str::to_owned),
            ..Default::default()
        };
        let mut response = (status, Json(body)).into_response();
        response.extensions_mut().insert(metadata);
        Ok(response)
    }
    async fn post<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        request: &T,
        stats: &RequestStats,
    ) -> Result<R, DbError> {
        let builder = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .json(request);
        let builder = match (path, &self.product_token_override) {
            (MOVEMENTS_PATH, Some(token)) => builder.header(PRODUCT_TOKEN_HEADER, token),
            _ => builder,
        };
        let response = builder.send().await.map_err(transport_error)?;
        Self::decode(response, stats).await
    }

    async fn decode<R: DeserializeOwned>(
        response: reqwest::Response,
        stats: &RequestStats,
    ) -> Result<R, DbError> {
        let status = response.status();
        if status.is_success() {
            return response.json().await.map_err(transport_error);
        }
        if let Ok(body) = response.json::<RpcResponse<()>>().await {
            body.into_outcome(stats);
        }
        match status {
            StatusCode::SERVICE_UNAVAILABLE => Err(DbError::Busy),
            status => Err(DbError::Config(format!("Core RPC returned {status}"))),
        }
    }
}

fn transport_error(error: reqwest::Error) -> DbError {
    if error.is_timeout() || error.is_connect() {
        DbError::Busy
    } else {
        DbError::Config(format!("Core RPC: {}", error.without_url()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_response_body_is_transport() {
        use http_body_util::{BodyExt, Full};
        let partial = Full::new(axum::body::Bytes::from_static(b"{"))
            .map_err(|never| match never {})
            .with_trailers(async {
                Some(Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)))
            });
        let response =
            reqwest::Response::from(axum::http::Response::new(reqwest::Body::wrap(partial)));
        let error = response.bytes().await.unwrap_err();
        assert!(matches!(
            CoreMovementRpcError::transport(error),
            CoreMovementRpcError::Transport(_) | CoreMovementRpcError::Busy
        ));
    }

    #[test]
    fn movement_rpc_failure_status() {
        use CoreMovementRpcError as Error;
        assert!(matches!(
            Error::status(StatusCode::BAD_REQUEST, false),
            Error::Invalid
        ));
        assert!(matches!(
            Error::status(StatusCode::CONFLICT, false),
            Error::Conflict
        ));
        assert!(matches!(
            Error::status(StatusCode::FORBIDDEN, false),
            Error::Unauthorized
        ));
        assert!(matches!(
            Error::status(StatusCode::SERVICE_UNAVAILABLE, false),
            Error::Busy
        ));
        assert!(matches!(
            Error::status(StatusCode::SERVICE_UNAVAILABLE, true),
            Error::ClosedBusinessDay
        ));
    }

    #[test]
    fn product_token_binds_both_identifiers() {
        let token = product_token("secret", "ab", "c");
        assert_eq!(
            token,
            "0d3301915b148f3e54a8b7802d06290d553b8e7c111f86e961de46c275139bfd"
        );
        assert_ne!(token, product_token("secret", "a", "bc"));
    }

    #[test]
    fn disabled_product_signing_rejects_tokens() {
        for key in [None, Some(""), Some("  ")] {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                PRODUCT_TOKEN_HEADER,
                product_token(key.unwrap_or_default(), "a", "b")
                    .parse()
                    .unwrap(),
            );
            assert_eq!(
                verify_product(key, &headers, "a", "b"),
                Err(StatusCode::FORBIDDEN)
            );
        }
    }

    #[tokio::test]
    async fn db_failure_merges_sql_telemetry() {
        let remote = Arc::new(Mutex::new(StatementStats {
            count: 4,
            slowest: Some(("failed_read".into(), Duration::from_millis(7))),
            ..Default::default()
        }));
        let response = RpcFailure::db(StatusCode::SERVICE_UNAVAILABLE, &remote).into_response();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
        let response = axum::http::Response::from_parts(parts, bytes);
        let stats = RequestStats::default();
        stats.lock().unwrap().count = 2;
        let result = CoreClient::decode::<()>(response.into(), &stats).await;
        assert!(matches!(result, Err(DbError::Busy)));
        let stats = stats.lock().unwrap();
        assert_eq!(stats.count, 6);
        assert_eq!(stats.slowest, remote.lock().unwrap().slowest);
    }

    #[tokio::test]
    async fn reconciliation_waits_for_detached_completion() {
        let tracker = Arc::new(RequestTracker::default());
        let guard = tracker.register("balance".into());
        let check = tracker.wait_completed("balance", Duration::from_secs(5));
        tokio::pin!(check);
        tokio::select! {
            biased;
            _ = &mut check => panic!("completion returned before commit"),
            _ = std::future::ready(()) => {}
        }
        let stats = RequestStats::default();
        stats.lock().unwrap().completion_committed = true;
        let _ = guard.response((), &stats);
        assert!(check.await.committed);
        assert!(
            tracker
                .wait_completed("balance", Duration::from_secs(5))
                .await
                .committed
        );
    }

    #[tokio::test]
    async fn blocked_admission_is_tracked() {
        let tracker = Arc::new(RequestTracker::default());
        let command = json!({"ctx":{"request_id":"blocked"}});
        let (tx, rx) = tokio::sync::oneshot::channel();
        let admission = tracked_admission(&tracker, &command, async { rx.await.unwrap() });
        tokio::pin!(admission);
        tokio::select! { biased; _ = &mut admission => panic!("admitted early"), _ = std::future::ready(()) => {} }
        assert!(
            tracker
                .wait_completed("blocked", Duration::ZERO)
                .await
                .in_flight
        );
        let probe = tracker.wait_completed("blocked", Duration::from_secs(5));
        tokio::pin!(probe);
        tokio::select! { biased; _ = &mut probe => panic!("probe returned early"), _ = std::future::ready(()) => {} }
        tx.send(Ok(())).unwrap();
        let (guard, ()) = admission.await.unwrap();
        let stats = RequestStats::default();
        stats.lock().unwrap().completion_committed = true;
        let _ = guard.response((), &stats);
        assert!(probe.await.committed);
    }

    #[tokio::test]
    async fn mutate_retains_ownership_after_pending_probe_and_failure() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let rpc = Router::new().route(
            COMPLETED_PATH,
            post(move || {
                let counter = counter.clone();
                async move {
                    if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        Ok(Json(CompletedResponse {
                            committed: false,
                            in_flight: true,
                        }))
                    } else {
                        Err(StatusCode::SERVICE_UNAVAILABLE)
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = CoreClient::new(
            format!("http://{}", listener.local_addr().unwrap()),
            "secret",
        )
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
        let stats = RequestStats::default();
        assert!(
            client
                .mutate::<_, bool>(PAYEES_DELETE_PATH, "request", &stats, ())
                .await
                .is_err()
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(stats.lock().unwrap().completion_committed);
        server.abort();
    }

    #[tokio::test]
    async fn read_and_mutation_merge_remote_statement_stats() {
        let rpc = Router::new()
            .route(
                PAYEES_LIST_PATH,
                post(|| async {
                    Json(json!({
                        "outcome": [], "statement_count": 2, "slowest_statement": "read",
                        "slowest_nanos": 10, "completion_committed": false
                    }))
                }),
            )
            .route(
                PAYEES_DELETE_PATH,
                post(|| async {
                    Json(json!({
                        "outcome": true, "statement_count": 3, "slowest_statement": "mutation",
                        "slowest_nanos": 20, "completion_committed": true
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = CoreClient::new(
            format!("http://{}", listener.local_addr().unwrap()),
            "secret",
        )
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
        let stats = RequestStats::default();
        client.list_payees("request", &stats, 1).await.unwrap();
        {
            let stats = stats.lock().unwrap();
            assert_eq!(stats.count, 2);
            assert_eq!(
                stats.slowest,
                Some(("read".into(), Duration::from_nanos(10)))
            );
        }
        assert!(
            client
                .mutate::<_, bool>(PAYEES_DELETE_PATH, "request", &stats, ())
                .await
                .unwrap()
        );
        let stats = stats.lock().unwrap();
        assert_eq!(stats.count, 5);
        assert_eq!(
            stats.slowest,
            Some(("mutation".into(), Duration::from_nanos(20)))
        );
        server.abort();
    }
}
