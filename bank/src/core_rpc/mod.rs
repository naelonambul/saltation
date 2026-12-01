use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, State};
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
use crate::features::{deposits, loans, payees, transfers};
use crate::shared::auth::PendingTouch;
use crate::shared::db::{DbError, StatementStats};
use crate::shared::telemetry::RequestStats;

const CORE_TOKEN_HEADER: &str = "x-core-token";
const REQUEST_ID_HEADER: &str = "x-request-id";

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

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/core/v1/healthz", get(healthz))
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
struct MutationResponse<T> {
    outcome: T,
    statement_count: u32,
    completion_committed: bool,
}

impl<T> MutationResponse<T> {
    fn new(outcome: T, stats: &RequestStats) -> Self {
        let stats = stats.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            outcome,
            statement_count: stats.count,
            completion_committed: stats.completion_committed,
        }
    }

    fn into_outcome(self, stats: &RequestStats) -> T {
        stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(&StatementStats {
                count: self.statement_count,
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

async fn healthz(_: CoreToken) -> Json<Value> {
    Json(json!({ "ok": true }))
}

async fn list(
    _: CoreToken,
    State(state): State<AppState>,
    Json(req): Json<ListRequest>,
) -> Result<Json<CustomerAccounts>, StatusCode> {
    core::read_customer_accounts(&state.db, &RequestStats::default(), req.customer_id)
        .await
        .map(Json)
        .map_err(db_status)
}

async fn balance(
    _: CoreToken,
    State(state): State<AppState>,
    Json(req): Json<BalanceRequest>,
) -> Result<Json<Option<AccountBalance>>, StatusCode> {
    core::read_balance(
        &state.db,
        &RequestStats::default(),
        req.customer_id,
        &req.fintech_use_num,
    )
    .await
    .map(Json)
    .map_err(db_status)
}

async fn history(
    _: CoreToken,
    State(state): State<AppState>,
    Json(read): Json<HistoryRead>,
) -> Result<Json<Option<HistoryPage>>, StatusCode> {
    core::read_history(&state.db, &RequestStats::default(), read)
        .await
        .map(Json)
        .map_err(db_status)
}

async fn execute_transfer(
    _: CoreToken,
    State(state): State<AppState>,
    Json(request): Json<MutationRequest<transfers::core::TransferCommand>>,
) -> Result<Json<MutationResponse<transfers::core::TransferAttempt>>, StatusCode> {
    let (command, stats) = request.into_parts();
    transfers::core::execute_transfer(&state.db, &stats, command)
        .await
        .map(|outcome| Json(MutationResponse::new(outcome, &stats)))
        .map_err(money_db_status)
}

async fn read_transfer_results(
    _: CoreToken,
    State(state): State<AppState>,
    Json(TransferResultsRequest {
        customer_id,
        org_bank_tran_ids,
    }): Json<TransferResultsRequest>,
) -> Result<Json<Vec<transfers::core::TransferResultRecord>>, StatusCode> {
    transfers::core::read_results(
        &state.db,
        &RequestStats::default(),
        customer_id,
        org_bank_tran_ids,
    )
    .await
    .map(Json)
    .map_err(money_db_status)
}

async fn inquire_recipient(
    _: CoreToken,
    State(state): State<AppState>,
    Json(RecipientRequest {
        bank_code,
        account_num,
    }): Json<RecipientRequest>,
) -> Result<Json<Result<String, payees::core::RecipientRejection>>, StatusCode> {
    payees::core::inquire_recipient(&state.db, &RequestStats::default(), bank_code, account_num)
        .await
        .map(Json)
        .map_err(db_status)
}

async fn register_payee(
    _: CoreToken,
    State(state): State<AppState>,
    Json(request): Json<MutationRequest<payees::core::RegisterPayeeCommand>>,
) -> Result<Json<MutationResponse<payees::core::RegisterPayeeOutcome>>, StatusCode> {
    let (command, stats) = request.into_parts();
    payees::core::register_payee(&state.db, &stats, command)
        .await
        .map(|outcome| Json(MutationResponse::new(outcome, &stats)))
        .map_err(db_status)
}

async fn list_payees(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ListRequest { customer_id }): Json<ListRequest>,
) -> Result<Json<Vec<payees::core::PayeeRecord>>, StatusCode> {
    payees::core::list_payees(&state.db, &RequestStats::default(), customer_id)
        .await
        .map(Json)
        .map_err(db_status)
}

async fn delete_payee(
    _: CoreToken,
    State(state): State<AppState>,
    Json(request): Json<MutationRequest<payees::core::DeletePayeeCommand>>,
) -> Result<Json<MutationResponse<bool>>, StatusCode> {
    let (command, stats) = request.into_parts();
    payees::core::delete_payee(&state.db, &stats, command)
        .await
        .map(|outcome| Json(MutationResponse::new(outcome, &stats)))
        .map_err(db_status)
}

async fn read_deposit_products(
    _: CoreToken,
    State(state): State<AppState>,
) -> Result<Json<Vec<deposits::core::ProductCatalogItem>>, StatusCode> {
    deposits::core::read_products(&state.db, &RequestStats::default())
        .await
        .map(Json)
        .map_err(money_db_status)
}

async fn read_deposit_detail(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<Option<deposits::core::DepositDetail>>, StatusCode> {
    deposits::core::read_detail(&state.db, &RequestStats::default(), id, customer_id)
        .await
        .map(Json)
        .map_err(money_db_status)
}

async fn read_deposit_identity(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<Option<deposits::core::Identity>>, StatusCode> {
    deposits::core::read_identity(&state.db, &RequestStats::default(), id, customer_id)
        .await
        .map(Json)
        .map_err(money_db_status)
}

async fn execute_deposit(
    _: CoreToken,
    State(state): State<AppState>,
    Json(request): Json<MutationRequest<deposits::core::Plan>>,
) -> Result<Json<MutationResponse<deposits::core::Attempt>>, StatusCode> {
    let (plan, stats) = request.into_parts();
    deposits::core::execute(&state.db, &stats, plan)
        .await
        .map(|outcome| Json(MutationResponse::new(outcome, &stats)))
        .map_err(money_db_status)
}

async fn read_loan_detail(
    _: CoreToken,
    State(state): State<AppState>,
    Json(ProductAccountRequest { id, customer_id }): Json<ProductAccountRequest>,
) -> Result<Json<Option<loans::core::LoanDetail>>, StatusCode> {
    loans::core::read_detail(&state.db, &RequestStats::default(), id, customer_id)
        .await
        .map(Json)
        .map_err(money_db_status)
}

async fn execute_loan(
    _: CoreToken,
    State(state): State<AppState>,
    Json(request): Json<MutationRequest<loans::core::Plan>>,
) -> Result<Json<MutationResponse<loans::core::Attempt>>, StatusCode> {
    let (plan, stats) = request.into_parts();
    loans::core::execute(&state.db, &stats, plan)
        .await
        .map(|outcome| Json(MutationResponse::new(outcome, &stats)))
        .map_err(money_db_status)
}

#[derive(Clone)]
pub struct CoreClient {
    client: reqwest::Client,
    base_url: String,
    token: String,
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
        })
    }

    pub(crate) async fn read_customer_accounts(
        &self,
        request_id: &str,
        customer_id: i64,
    ) -> Result<CustomerAccounts, DbError> {
        self.post(LIST_PATH, request_id, &ListRequest { customer_id })
            .await
    }

    pub(crate) async fn read_balance(
        &self,
        request_id: &str,
        customer_id: i64,
        fintech_use_num: &str,
    ) -> Result<Option<AccountBalance>, DbError> {
        let request = BalanceRequest {
            customer_id,
            fintech_use_num: fintech_use_num.to_owned(),
        };
        self.post(BALANCE_PATH, request_id, &request).await
    }

    pub(crate) async fn read_history(
        &self,
        request_id: &str,
        read: HistoryRead,
    ) -> Result<Option<HistoryPage>, DbError> {
        self.post(HISTORY_PATH, request_id, &read).await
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
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> Result<Vec<transfers::core::TransferResultRecord>, DbError> {
        self.post(
            TRANSFERS_RESULTS_PATH,
            request_id,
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
        bank_code: String,
        account_num: String,
    ) -> Result<Result<String, payees::core::RecipientRejection>, DbError> {
        self.post(
            PAYEES_INQUIRE_PATH,
            request_id,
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
        customer_id: i64,
    ) -> Result<Vec<payees::core::PayeeRecord>, DbError> {
        self.post(PAYEES_LIST_PATH, request_id, &ListRequest { customer_id })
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
    ) -> Result<Vec<deposits::core::ProductCatalogItem>, DbError> {
        self.post(DEPOSITS_PRODUCTS_PATH, request_id, &()).await
    }

    pub(crate) async fn read_deposit_detail(
        &self,
        request_id: &str,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::core::DepositDetail>, DbError> {
        self.post(
            DEPOSITS_DETAIL_PATH,
            request_id,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub(crate) async fn read_deposit_identity(
        &self,
        request_id: &str,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::core::Identity>, DbError> {
        self.post(
            DEPOSITS_IDENTITY_PATH,
            request_id,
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
        id: i64,
        customer_id: i64,
    ) -> Result<Option<loans::core::LoanDetail>, DbError> {
        self.post(
            LOANS_DETAIL_PATH,
            request_id,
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

    async fn mutate<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        stats: &RequestStats,
        command: T,
    ) -> Result<R, DbError> {
        let request = MutationRequest::new(command, stats);
        let response: MutationResponse<R> = self.post(path, request_id, &request).await?;
        Ok(response.into_outcome(stats))
    }

    async fn post<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        request: &T,
    ) -> Result<R, DbError> {
        let response = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .json(request)
            .send()
            .await
            .map_err(transport_error)?;
        match response.status() {
            StatusCode::SERVICE_UNAVAILABLE => Err(DbError::Busy),
            status if status.is_success() => response.json().await.map_err(transport_error),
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
