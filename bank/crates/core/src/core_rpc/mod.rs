pub mod movements;

use axum::Extension;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::{StatusCode, request::Parts};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::features::accounts::core::{
    self, AccountBalance, CustomerAccounts, HistoryPage, HistoryRead,
};
use crate::features::internal::{ClockAdvance, ClockSet, clock_error};
use crate::features::{atm, cards, deposits, inbound, loans, payees, transfers};
use crate::shared::api::{self, ApiError};
use crate::shared::clock::business_date;
use crate::shared::context::{Listener, RequestContext};
use crate::shared::db::DbError;
use crate::shared::telemetry::RequestStats;
use axum::response::Response;

#[derive(Clone)]
pub struct CoreState {
    pub db: crate::shared::db::Db,
    pub clock: crate::shared::clock::Clock,
    pub core_rpc_token: Option<String>,
}

const SELECT_COMPLETED: crate::shared::db::SqlStmt =
    crate::sql_stmt!("core.select_completed", "sql/select_completed.sql");

struct Pending {
    sender: watch::Sender<Option<(bool, bool)>>,
    count: usize,
    committed: bool,
    terminal_known: bool,
}

#[derive(Default)]
struct TrackerState {
    active: HashMap<String, Pending>,
    recent: HashMap<String, bool>,
    order: VecDeque<String>,
}

#[derive(Default)]
struct RequestTracker(Mutex<TrackerState>);

struct Tracked {
    tracker: Arc<RequestTracker>,
    id: String,
    committed: bool,
    terminal_known: bool,
}

impl RequestTracker {
    fn register(self: &Arc<Self>, id: String) -> Tracked {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = state.active.entry(id.clone()).or_insert_with(|| Pending {
            sender: watch::channel(None).0,
            count: 0,
            committed: false,
            terminal_known: true,
        });
        pending.count += 1;
        Tracked {
            tracker: self.clone(),
            id,
            committed: false,
            terminal_known: false,
        }
    }

    fn after_database_probe(&self, id: &str, committed: bool) -> CompletedResponse {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let committed = committed || state.recent.get(id) == Some(&true);
        let in_flight = !committed && state.active.contains_key(id);
        CompletedResponse {
            committed,
            in_flight,
            terminal_known: committed || (!in_flight && state.recent.contains_key(id)),
        }
    }

    async fn wait_completed(&self, id: &str, slice: Duration) -> CompletedResponse {
        let mut rx = {
            let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match state.active.get(id) {
                Some(pending) => pending.sender.subscribe(),
                None => {
                    return CompletedResponse {
                        committed: state.recent.get(id).copied().unwrap_or(false),
                        terminal_known: state.recent.contains_key(id),
                        in_flight: false,
                    };
                }
            }
        };
        match tokio::time::timeout(slice, rx.wait_for(Option::is_some)).await {
            Ok(result) => {
                let (committed, terminal_known) =
                    result.ok().and_then(|v| *v).unwrap_or((false, false));
                CompletedResponse {
                    committed,
                    terminal_known,
                    in_flight: false,
                }
            }
            Err(_) => CompletedResponse {
                committed: false,
                in_flight: true,
                terminal_known: false,
            },
        }
    }
}

impl Tracked {
    fn response<T>(mut self, outcome: T, stats: &RequestStats) -> Json<RpcResponse<T>> {
        let response = RpcResponse::new(outcome, stats);
        self.committed = response.completion_committed;
        self.terminal_known = true;
        Json(response)
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        let mut state = self.tracker.0.lock().unwrap_or_else(|e| e.into_inner());
        let recent = state.recent.get(&self.id).copied();
        if let Some(pending) = state.active.get_mut(&self.id) {
            pending.count -= 1;
            pending.committed |= self.committed;
            pending.terminal_known &= self.terminal_known;
            if pending.count == 0 {
                let committed = pending.committed || recent == Some(true);
                let terminal_known = committed || pending.terminal_known;
                pending
                    .sender
                    .send_replace(Some((committed, terminal_known)));
                state.active.remove(&self.id);
                if terminal_known {
                    if state.recent.insert(self.id.clone(), committed).is_none() {
                        state.order.push_back(self.id.clone());
                    }
                    if state.order.len() > 4096
                        && let Some(old) = state.order.pop_front()
                    {
                        state.recent.remove(&old);
                    }
                } else {
                    state.recent.remove(&self.id);
                    state.order.retain(|id| id != &self.id);
                }
            }
        }
    }
}

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S>
where
    CoreState: axum::extract::FromRef<S>,
{
    router_with_signing_key(std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY").ok())
}

pub fn router_with_signing_key<S: Clone + Send + Sync + 'static>(
    signing_key: Option<String>,
) -> Router<S>
where
    CoreState: axum::extract::FromRef<S>,
{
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
        .route(SEED_ACCOUNTS_PATH, post(seed_accounts))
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
        .layer(Extension(Arc::new(signing_key)))
        .layer(Extension(Arc::new(RequestTracker::default())))
}

struct CoreToken;

impl<S: Send + Sync> FromRequestParts<S> for CoreToken
where
    CoreState: axum::extract::FromRef<S>,
{
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, StatusCode> {
        let state = <CoreState as axum::extract::FromRef<S>>::from_ref(state);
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

pub use bank_common::core_rpc::{
    BalanceRequest, CompletedRequest, CompletedResponse, ListRequest, MovementQuery,
    MutationRequest, ProductAccountRequest, RecipientRequest, RpcResponse, SessionTouch,
    TransferResultsRequest, product_token,
};
use bank_common::core_rpc::{
    ReadinessChallenge, RpcFailure, readiness_proof, routes::*, verify_readiness,
};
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

async fn completed(
    _: CoreToken,
    State(state): State<CoreState>,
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
    let request_id = request.request_id.clone();
    let row = state
        .db
        .run_in(&stats, move |s| {
            s.query_opt::<i64>(&SELECT_COMPLETED, &[&request.request_id])
        })
        .await
        .map_err(|error| RpcFailure::db(db_status(error), &stats))?;
    Ok(Json(
        tracker.after_database_probe(&request_id, row.is_some()),
    ))
}

async fn clock_set(
    _: CoreToken,
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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

const READY_PING: crate::shared::db::SqlStmt = crate::shared::db::SqlStmt {
    name: "core.readyz",
    sql: "SELECT 1 FROM DUAL",
};

async fn healthz(
    _: CoreToken,
    State(state): State<CoreState>,
    Extension(signing_key): Extension<Arc<Option<String>>>,
    Query(challenge): Query<std::collections::HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let Some(key) = signing_key.as_deref().filter(|key| !key.trim().is_empty()) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "product_signing_key": "missing"})),
        );
    };
    let challenge = if challenge.is_empty() {
        None
    } else {
        Some(ReadinessChallenge {
            nonce: challenge.get("nonce").cloned().unwrap_or_default(),
            proof: challenge.get("proof").cloned().unwrap_or_default(),
        })
    };
    if challenge.as_ref().is_some_and(|challenge| {
        !verify_readiness(Some(key), &challenge.nonce, &challenge.proof, false)
    }) {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"ok": false})));
    }
    if !matches!(
        state.db.run(|s| s.query_row::<i64>(&READY_PING, &[])).await,
        Ok(1)
    ) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "oracle": "unavailable"})),
        );
    }
    let body = match challenge {
        Some(challenge) => {
            json!({"ok": true, "proof": readiness_proof(key, &challenge.nonce, true)})
        }
        None => json!({"ok": true}),
    };
    (StatusCode::OK, Json(body))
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

async fn list(
    _: CoreToken,
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
    Json(read): Json<HistoryRead>,
) -> Result<Json<RpcResponse<Option<HistoryPage>>>, RpcFailure> {
    let _ticket = state.clock.enter().await.map_err(db_status)?;
    let stats = RequestStats::default();
    core::read_history(&state.db, &stats, read)
        .await
        .map(|outcome| Json(RpcResponse::new(outcome, &stats)))
        .map_err(|error| RpcFailure::db(db_status(error), &stats))
}

async fn seed_accounts(
    _: CoreToken,
    State(state): State<CoreState>,
    Extension(tracker): Extension<Arc<RequestTracker>>,
    Json(request): Json<MutationRequest<Value>>,
) -> Result<Json<RpcResponse<Vec<crate::features::internal::SeededAccount>>>, RpcFailure> {
    let (guard, ticket) = tracked_admission(&tracker, &request.command, async {
        state.clock.enter().await.map_err(db_status)
    })
    .await?;
    let (command, stats) = admitted_command(request, ticket.rolled_through)?;
    tokio::spawn(async move {
        let _ticket = ticket;
        crate::features::internal::seed_accounts(&state.db, &stats, command)
            .await
            .map(|outcome| guard.response(outcome, &stats))
            .map_err(|error| RpcFailure::db(money_db_status(error), &stats))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn execute_transfer(
    _: CoreToken,
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    State(state): State<CoreState>,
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
    let (command, stats) =
        admitted_command(request, ticket.rolled_through).map_err(RpcFailure::movement_admission)?;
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
    State(state): State<CoreState>,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_auth_rejects_wrong_keys_and_reflected_responses() {
        let nonce = "a".repeat(64);
        let proof = readiness_proof("key", &nonce, false);
        assert!(verify_readiness(Some("key"), &nonce, &proof, false));
        assert!(!verify_readiness(Some("other"), &nonce, &proof, false));
        assert!(!verify_readiness(
            Some("key"),
            &nonce,
            &readiness_proof("key", &nonce, true),
            false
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
    async fn completion_distinguishes_terminal_missing_and_interrupted() {
        let tracker = Arc::new(RequestTracker::default());
        let missing = tracker.wait_completed("missing", Duration::ZERO).await;
        assert!(!missing.terminal_known);
        assert!(!missing.committed);
        assert!(!missing.in_flight);
        let guard = tracker.register("negative".into());
        let pending = tracker.wait_completed("negative", Duration::ZERO).await;
        assert!(pending.in_flight);
        assert!(!pending.terminal_known);
        let _ = guard.response((), &RequestStats::default());
        let negative = tracker.wait_completed("negative", Duration::ZERO).await;
        assert!(negative.terminal_known);
        assert!(!negative.committed);
        assert!(!negative.in_flight);
        drop(tracker.register("interrupted".into()));
        assert!(
            !tracker
                .wait_completed("interrupted", Duration::ZERO)
                .await
                .terminal_known
        );
    }

    #[tokio::test]
    async fn database_probe_rechecks_terminal_state_after_new_registration() {
        let tracker = Arc::new(RequestTracker::default());
        let _ = tracker
            .register("reused".into())
            .response((), &RequestStats::default());
        let before = tracker.wait_completed("reused", Duration::ZERO).await;
        assert!(before.terminal_known);
        assert!(!before.committed);

        let guard = tracker.register("reused".into());
        let during = tracker.after_database_probe("reused", false);
        assert!(during.in_flight);
        assert!(!during.terminal_known);
        assert!(!during.committed);

        let positive = tracker.after_database_probe("reused", true);
        assert!(positive.committed);
        assert!(positive.terminal_known);

        drop(guard);
        let interrupted = tracker.after_database_probe("reused", false);
        assert!(!interrupted.in_flight);
        assert!(!interrupted.terminal_known);
        assert!(!interrupted.committed);

        let _ = tracker
            .register("reused".into())
            .response((), &RequestStats::default());
        let terminal = tracker.after_database_probe("reused", false);
        assert!(terminal.terminal_known);
        assert!(!terminal.in_flight);
        assert!(!terminal.committed);
    }

    #[tokio::test]
    async fn evicted_terminal_outcome_is_unknown() {
        let tracker = Arc::new(RequestTracker::default());
        for id in 0..4097 {
            let _ = tracker
                .register(id.to_string())
                .response((), &RequestStats::default());
        }
        assert!(
            !tracker
                .wait_completed("0", Duration::ZERO)
                .await
                .terminal_known
        );
        assert!(
            tracker
                .wait_completed("4096", Duration::ZERO)
                .await
                .terminal_known
        );
    }

    #[test]
    fn completion_probe_excludes_product_movements() {
        assert!(
            include_str!("sql/select_completed.sql").contains("request_type <> 'PRODUCT_MOVEMENT'")
        );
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
}
