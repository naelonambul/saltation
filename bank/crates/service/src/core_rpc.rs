use axum::response::Response;
use axum::{Json, http::StatusCode, response::IntoResponse};
use bank_common::core_rpc::accounts::{AccountBalance, CustomerAccounts, HistoryPage, HistoryRead};
use bank_common::core_rpc::internal::{ClockAdvance, ClockSet};
use bank_common::core_rpc::routes::*;
pub use bank_common::core_rpc::*;
use bank_common::shared::{db::DbError, telemetry::RequestStats};
use movements::MovementError;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

trait RpcErrorExt {
    fn transport(error: reqwest::Error) -> Self;
    fn status(status: StatusCode, closed: bool) -> Self;
}
impl RpcErrorExt for CoreMovementRpcError {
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
            let mut decoded: RpcResponse<movements::MovementResponse> =
                serde_json::from_slice(&body)
                    .map_err(|error| CoreMovementRpcError::Config(error.to_string()))?;
            decoded.completion_committed = false;
            return Ok(decoded.into_outcome(stats));
        }
        let closed = response
            .headers()
            .get(CLOSED_DAY_HEADER)
            .is_some_and(|value| value == "1");
        if let Ok(mut body) = response.json::<RpcResponse<()>>().await {
            body.completion_committed = false;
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
            let mut body = response
                .json::<RpcResponse<()>>()
                .await
                .map_err(transport_error)?;
            body.completion_committed = false;
            body.into_outcome(stats);
            return Ok(None);
        }
        let mut record: RpcResponse<movements::MovementRecord> =
            Self::decode_movement(response, stats).await?;
        record.completion_committed = false;
        Ok(Some(record.into_outcome(stats)))
    }

    pub async fn clock_set(&self, request_id: &str, body: &ClockSet) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/set", request_id, body)
            .await
    }
    pub async fn clock_advance(
        &self,
        request_id: &str,
        body: &ClockAdvance,
    ) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/advance", request_id, body)
            .await
    }
    pub async fn clock_go_live(&self, request_id: &str) -> Result<Response, DbError> {
        self.clock_request("/core/v1/clock/live", request_id, &())
            .await
    }
    pub async fn healthz(&self) -> Result<(), DbError> {
        let key = std::env::var("SALTATION_CORE_PRODUCT_SIGNING_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| DbError::Config("Core readiness signing key missing".into()))?;
        let nonce = rand::random::<[u8; 32]>()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let response = self
            .client
            .get(format!("{}/core/v1/healthz", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .query(&ReadinessChallenge {
                proof: readiness_proof(&key, &nonce, false),
                nonce: nonce.clone(),
            })
            .send()
            .await
            .map_err(transport_error)?;
        if !response.status().is_success() {
            return Err(DbError::Busy);
        }
        let body: Value = response.json().await.map_err(transport_error)?;
        validate_readiness_response(&key, &nonce, &body)
    }

    pub async fn read_customer_accounts(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
    ) -> Result<CustomerAccounts, DbError> {
        self.read(LIST_PATH, request_id, stats, &ListRequest { customer_id })
            .await
    }

    pub async fn read_balance(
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

    pub async fn read_history(
        &self,
        request_id: &str,
        stats: &RequestStats,
        read: HistoryRead,
    ) -> Result<Option<HistoryPage>, DbError> {
        self.read(HISTORY_PATH, request_id, stats, &read).await
    }

    pub async fn execute_transfer(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: transfers::TransferCommand,
    ) -> Result<transfers::TransferAttempt, DbError> {
        self.mutate(TRANSFERS_EXECUTE_PATH, request_id, stats, command)
            .await
    }

    pub async fn read_transfer_results(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> Result<Vec<transfers::TransferResultRecord>, DbError> {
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

    pub async fn inquire_recipient(
        &self,
        request_id: &str,
        stats: &RequestStats,
        bank_code: String,
        account_num: String,
    ) -> Result<Result<String, payees::RecipientRejection>, DbError> {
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

    pub async fn register_payee(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: payees::RegisterPayeeCommand,
    ) -> Result<payees::RegisterPayeeOutcome, DbError> {
        self.mutate(PAYEES_REGISTER_PATH, request_id, stats, command)
            .await
    }

    pub async fn list_payees(
        &self,
        request_id: &str,
        stats: &RequestStats,
        customer_id: i64,
    ) -> Result<Vec<payees::PayeeRecord>, DbError> {
        self.read(
            PAYEES_LIST_PATH,
            request_id,
            stats,
            &ListRequest { customer_id },
        )
        .await
    }

    pub async fn delete_payee(
        &self,
        request_id: &str,
        stats: &RequestStats,
        command: payees::DeletePayeeCommand,
    ) -> Result<bool, DbError> {
        self.mutate(PAYEES_DELETE_PATH, request_id, stats, command)
            .await
    }

    pub async fn read_deposit_products(
        &self,
        request_id: &str,
        stats: &RequestStats,
    ) -> Result<Vec<deposits::ProductCatalogItem>, DbError> {
        self.read(DEPOSITS_PRODUCTS_PATH, request_id, stats, &())
            .await
    }

    pub async fn read_deposit_detail(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::DepositDetail>, DbError> {
        self.read(
            DEPOSITS_DETAIL_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub async fn read_deposit_identity(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<deposits::Identity>, DbError> {
        self.read(
            DEPOSITS_IDENTITY_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub async fn execute_deposit(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: deposits::Plan,
    ) -> Result<deposits::Attempt, DbError> {
        self.mutate(DEPOSITS_EXECUTE_PATH, request_id, stats, plan)
            .await
    }

    pub async fn read_loan_detail(
        &self,
        request_id: &str,
        stats: &RequestStats,
        id: i64,
        customer_id: i64,
    ) -> Result<Option<loans::LoanDetail>, DbError> {
        self.read(
            LOANS_DETAIL_PATH,
            request_id,
            stats,
            &ProductAccountRequest { id, customer_id },
        )
        .await
    }

    pub async fn execute_loan(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: loans::Plan,
    ) -> Result<loans::Attempt, DbError> {
        self.mutate(LOANS_EXECUTE_PATH, request_id, stats, plan)
            .await
    }

    pub async fn atm_balance(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &atm::Plan,
    ) -> Result<atm::Attempt, DbError> {
        self.mutate(ATM_BALANCE_PATH, request_id, stats, plan).await
    }

    pub async fn atm_cash(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &atm::Plan,
    ) -> Result<atm::Attempt, DbError> {
        self.mutate(ATM_CASH_PATH, request_id, stats, plan).await
    }

    pub async fn cards_payments(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &cards::Plan,
    ) -> Result<cards::Attempt, DbError> {
        self.mutate(CARDS_PAYMENTS_PATH, request_id, stats, plan)
            .await
    }

    pub async fn inbound_deposits(
        &self,
        request_id: &str,
        stats: &RequestStats,
        plan: &inbound::Plan,
    ) -> Result<inbound::Attempt, DbError> {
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

    async fn mutate<T: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        request_id: &str,
        stats: &RequestStats,
        command: T,
    ) -> Result<R, DbError> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let request = MutationRequest::new(command, stats);
        let result = tokio::time::timeout_at(
            deadline.min(tokio::time::Instant::now() + Duration::from_secs(15)),
            self.post::<_, RpcResponse<R>>(path, request_id, &request, stats),
        )
        .await
        .unwrap_or(Err(DbError::Busy));
        match result {
            Ok(mut response) => {
                if path == MOVEMENTS_PATH {
                    response.completion_committed = false;
                }
                Ok(response.into_outcome(stats))
            }
            Err(err) => {
                if path != MOVEMENTS_PATH
                    && !stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .completion_committed
                {
                    let state = reconcile(deadline, || {
                        self.post::<_, CompletedResponse>(
                            COMPLETED_PATH,
                            request_id,
                            CompletedRequest {
                                request_id: request_id.to_owned(),
                            },
                            stats,
                        )
                    })
                    .await;
                    match state {
                        CompletionState::Committed => {
                            stats
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .completion_committed = true;
                        }
                        CompletionState::NotCommitted => {}
                        CompletionState::Unknown(reason) => {
                            let mut guard = stats.lock().unwrap_or_else(|e| e.into_inner());
                            guard.completion_committed = false;
                            guard.core_completion_unknown = true;
                            drop(guard);
                            metrics::counter!("bank_core_completion_unknown_total", "reason" => reason).increment(1);
                            tracing::warn!(%request_id, reason, core_completion = "unknown", "Core completion could not be established");
                        }
                    }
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
        let metadata = bank_common::shared::outcome::ResponseMetadata {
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
        request: T,
        stats: &RequestStats,
    ) -> Result<R, DbError> {
        let builder = self
            .client
            .post(format!("{}{path}", self.base_url))
            .header(CORE_TOKEN_HEADER, &self.token)
            .header(REQUEST_ID_HEADER, request_id)
            .json(&request);
        let builder = match (path, &self.product_token_override) {
            (MOVEMENTS_PATH, Some(token)) => builder.header(PRODUCT_TOKEN_HEADER, token),
            _ => builder,
        };
        let response = builder.send().await.map_err(transport_error)?;
        if path == MOVEMENTS_PATH {
            Self::decode_movement(response, stats).await
        } else {
            Self::decode(response, stats).await
        }
    }

    async fn decode_movement<R: DeserializeOwned>(
        response: reqwest::Response,
        stats: &RequestStats,
    ) -> Result<R, DbError> {
        let isolated = RequestStats::default();
        let result = Self::decode(response, &isolated).await;
        let mut remote = isolated.lock().unwrap_or_else(|e| e.into_inner());
        remote.completion_committed = false;
        stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(&remote);
        result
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

#[derive(Debug, PartialEq, Eq)]
enum CompletionState {
    Committed,
    NotCommitted,
    Unknown(&'static str),
}

async fn reconcile<F: Future<Output = Result<CompletedResponse, DbError>>>(
    deadline: tokio::time::Instant,
    probe: impl Fn() -> F,
) -> CompletionState {
    reconcile_with(
        deadline,
        || async { tokio::time::timeout_at(deadline, probe()).await.ok() },
        tokio::time::Instant::now,
        tokio::time::sleep_until,
        |cap| rand::random_range(0..=cap),
    )
    .await
}

async fn reconcile_with<
    F: Future<Output = Option<Result<CompletedResponse, DbError>>>,
    S: Future<Output = ()>,
>(
    deadline: tokio::time::Instant,
    probe: impl Fn() -> F,
    now: impl Fn() -> tokio::time::Instant,
    sleep: impl Fn(tokio::time::Instant) -> S,
    jitter: impl Fn(u64) -> u64,
) -> CompletionState {
    let mut backoff_ms = 25;
    loop {
        if now() >= deadline {
            return CompletionState::Unknown("deadline");
        }
        let response = match probe().await {
            None => return CompletionState::Unknown("deadline"),
            Some(Err(_)) => return CompletionState::Unknown("probe_failure"),
            Some(Ok(response)) => response,
        };
        if response.committed {
            return CompletionState::Committed;
        }
        if !response.in_flight {
            return if response.terminal_known {
                CompletionState::NotCommitted
            } else {
                CompletionState::Unknown("missing_tracker")
            };
        }
        let jitter = jitter(backoff_ms / 2);
        sleep(deadline.min(now() + Duration::from_millis(backoff_ms + jitter))).await;
        backoff_ms = (backoff_ms * 2).min(500);
    }
}

fn transport_error(error: reqwest::Error) -> DbError {
    if error.is_timeout() || error.is_connect() {
        DbError::Busy
    } else {
        DbError::Config(format!("Core RPC: {}", error.without_url()))
    }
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

impl CoreOps for CoreClient {
    fn seed_accounts<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: internal::SeedAccounts,
    ) -> CoreFuture<'a, Result<Vec<internal::SeededAccount>, DbError>> {
        Box::pin(self.mutate(SEED_ACCOUNTS_PATH, request_id, stats, command))
    }
    fn post_movement_typed<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: &'a movements::MovementCommand,
    ) -> CoreFuture<
        'a,
        Result<Result<movements::MovementResponse, CoreMovementRpcError>, movements::MovementError>,
    > {
        Box::pin(async move {
            let token = token(&command.product_domain, &command.caller_id)?;
            Ok(self
                .post_movement_typed(request_id, stats, command, &token)
                .await)
        })
    }
    fn get_movement<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        product_domain: &'a str,
        caller_id: &'a str,
        key: &'a str,
    ) -> CoreFuture<'a, Result<Option<movements::MovementRecord>, movements::MovementError>> {
        Box::pin(async move {
            let token = token(product_domain, caller_id)?;
            self.get_movement(request_id, stats, product_domain, caller_id, key, &token)
                .await
                .map_err(movements::MovementError::Db)
        })
    }
    fn clock_set<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
        body: &'a ClockSet,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(self.clock_set(&ctx.request_id, body))
    }
    fn clock_advance<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
        body: &'a ClockAdvance,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(self.clock_advance(&ctx.request_id, body))
    }
    fn clock_go_live<'a>(
        &'a self,
        ctx: &'a bank_common::shared::context::RequestContext,
    ) -> CoreFuture<'a, Result<Response, DbError>> {
        Box::pin(self.clock_go_live(&ctx.request_id))
    }
    fn healthz<'a>(&'a self) -> CoreFuture<'a, Result<CoreHealth, DbError>> {
        Box::pin(async move { self.healthz().await.map(|()| CoreHealth::Remote) })
    }
    fn read_customer_accounts<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<CustomerAccounts, DbError>> {
        Box::pin(self.read_customer_accounts(request_id, stats, customer_id))
    }
    fn read_balance<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        fintech_use_num: &'a str,
    ) -> CoreFuture<'a, Result<Option<AccountBalance>, DbError>> {
        Box::pin(self.read_balance(request_id, stats, customer_id, fintech_use_num))
    }
    fn read_history<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        read: HistoryRead,
    ) -> CoreFuture<'a, Result<Option<HistoryPage>, DbError>> {
        Box::pin(self.read_history(request_id, stats, read))
    }
    fn execute_transfer<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: transfers::TransferCommand,
    ) -> CoreFuture<'a, Result<transfers::TransferAttempt, DbError>> {
        Box::pin(self.execute_transfer(request_id, stats, command))
    }
    fn read_transfer_results<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
        org_bank_tran_ids: Vec<String>,
    ) -> CoreFuture<'a, Result<Vec<transfers::TransferResultRecord>, DbError>> {
        Box::pin(self.read_transfer_results(request_id, stats, customer_id, org_bank_tran_ids))
    }
    fn inquire_recipient<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        bank_code: String,
        account_num: String,
    ) -> CoreFuture<'a, Result<Result<String, payees::RecipientRejection>, DbError>> {
        Box::pin(self.inquire_recipient(request_id, stats, bank_code, account_num))
    }
    fn register_payee<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::RegisterPayeeCommand,
    ) -> CoreFuture<'a, Result<payees::RegisterPayeeOutcome, DbError>> {
        Box::pin(self.register_payee(request_id, stats, command))
    }
    fn list_payees<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Vec<payees::PayeeRecord>, DbError>> {
        Box::pin(self.list_payees(request_id, stats, customer_id))
    }
    fn delete_payee<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        command: payees::DeletePayeeCommand,
    ) -> CoreFuture<'a, Result<bool, DbError>> {
        Box::pin(self.delete_payee(request_id, stats, command))
    }
    fn read_deposit_products<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
    ) -> CoreFuture<'a, Result<Vec<deposits::ProductCatalogItem>, DbError>> {
        Box::pin(self.read_deposit_products(request_id, stats))
    }
    fn read_deposit_detail<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::DepositDetail>, DbError>> {
        Box::pin(self.read_deposit_detail(request_id, stats, id, customer_id))
    }
    fn read_deposit_identity<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<deposits::Identity>, DbError>> {
        Box::pin(self.read_deposit_identity(request_id, stats, id, customer_id))
    }
    fn execute_deposit<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: deposits::Plan,
    ) -> CoreFuture<'a, Result<deposits::Attempt, DbError>> {
        Box::pin(self.execute_deposit(request_id, stats, plan))
    }
    fn read_loan_detail<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        id: i64,
        customer_id: i64,
    ) -> CoreFuture<'a, Result<Option<loans::LoanDetail>, DbError>> {
        Box::pin(self.read_loan_detail(request_id, stats, id, customer_id))
    }
    fn execute_loan<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: loans::Plan,
    ) -> CoreFuture<'a, Result<loans::Attempt, DbError>> {
        Box::pin(self.execute_loan(request_id, stats, plan))
    }
    fn atm_balance<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>> {
        Box::pin(async move { self.atm_balance(request_id, stats, &plan).await })
    }
    fn atm_cash<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: atm::Plan,
    ) -> CoreFuture<'a, Result<atm::Attempt, DbError>> {
        Box::pin(async move { self.atm_cash(request_id, stats, &plan).await })
    }
    fn cards_payments<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: cards::Plan,
    ) -> CoreFuture<'a, Result<cards::Attempt, DbError>> {
        Box::pin(async move { self.cards_payments(request_id, stats, &plan).await })
    }
    fn inbound_deposits<'a>(
        &'a self,
        request_id: &'a str,
        stats: &'a RequestStats,
        plan: inbound::Plan,
    ) -> CoreFuture<'a, Result<inbound::Attempt, DbError>> {
        Box::pin(async move { self.inbound_deposits(request_id, stats, &plan).await })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::post};
    use bank_common::shared::db::StatementStats;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    #[tokio::test]
    async fn reconciliation_terminal_states() {
        for (committed, terminal_known, expected) in [
            (true, false, CompletionState::Committed),
            (false, true, CompletionState::NotCommitted),
            (false, false, CompletionState::Unknown("missing_tracker")),
        ] {
            let actual = reconcile(tokio::time::Instant::now() + Duration::from_secs(1), || {
                std::future::ready(Ok(CompletedResponse {
                    committed,
                    terminal_known,
                    in_flight: false,
                }))
            })
            .await;
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn reconciliation_probe_failure_is_unknown() {
        assert_eq!(
            reconcile(tokio::time::Instant::now() + Duration::from_secs(1), || {
                std::future::ready(Err(DbError::Busy))
            })
            .await,
            CompletionState::Unknown("probe_failure")
        );
    }

    #[tokio::test]
    async fn reconciliation_expired_aggregate_deadline_never_probes() {
        assert_eq!(
            reconcile(tokio::time::Instant::now(), || async {
                panic!("expired deadline must not probe")
            })
            .await,
            CompletionState::Unknown("deadline")
        );
    }

    #[tokio::test]
    async fn reconciliation_pending_is_bounded() {
        let start = tokio::time::Instant::now();
        let now = std::cell::Cell::new(start);
        let calls = std::cell::Cell::new(0);
        let sleeps = std::cell::RefCell::new(Vec::new());
        let deadline = start + Duration::from_secs(20);
        let result = reconcile_with(
            deadline,
            || {
                calls.set(calls.get() + 1);
                std::future::ready(Some(Ok(CompletedResponse {
                    committed: false,
                    terminal_known: false,
                    in_flight: true,
                })))
            },
            || now.get(),
            |until| {
                sleeps.borrow_mut().push(until - now.get());
                now.set(until);
                std::future::ready(())
            },
            |cap| cap,
        )
        .await;
        assert_eq!(result, CompletionState::Unknown("deadline"));
        assert_eq!(now.get(), deadline);
        assert_eq!(calls.get(), sleeps.borrow().len());
        assert!(calls.get() < 40);
        assert!(
            sleeps
                .borrow()
                .iter()
                .all(|d| *d <= Duration::from_millis(750))
        );
        assert_eq!(sleeps.borrow()[0], Duration::from_millis(37));
    }

    #[tokio::test]
    async fn reconciliation_hung_probe_is_bounded() {
        let start = tokio::time::Instant::now();
        assert_eq!(
            reconcile_with(
                start + Duration::from_secs(20),
                || std::future::ready(None),
                || start,
                |_| async { panic!("timed out probe must not sleep") },
                |_| 0,
            )
            .await,
            CompletionState::Unknown("deadline")
        );
    }

    #[tokio::test]
    async fn reconciliation_cancellation_drops_probe() {
        struct Dropped(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut future = Box::pin(reconcile(
            tokio::time::Instant::now() + Duration::from_secs(20),
            || async {
                let _guard = Dropped(dropped.clone());
                std::future::pending().await
            },
        ));
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(future);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    async fn mock_client(rpc: Router) -> (CoreClient, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = CoreClient::new(
            format!("http://{}", listener.local_addr().unwrap()),
            "secret",
        )
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
        (client, server)
    }

    #[tokio::test]
    async fn mutation_error_preserves_only_proven_ownership() {
        for committed in [false, true] {
            let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = probes.clone();
            let rpc = Router::new()
                .route(
                    PAYEES_DELETE_PATH,
                    post(move || async move {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "outcome": null, "statement_count": 2,
                                "completion_committed": committed
                            })),
                        )
                    }),
                )
                .route(
                    COMPLETED_PATH,
                    post(move || {
                        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        async { StatusCode::SERVICE_UNAVAILABLE }
                    }),
                );
            let (client, server) = mock_client(rpc).await;
            let stats = RequestStats::default();
            assert!(
                client
                    .mutate::<_, bool>(PAYEES_DELETE_PATH, "request", &stats, ())
                    .await
                    .is_err()
            );
            assert_eq!(stats.lock().unwrap().completion_committed, committed);
            assert_eq!(
                probes.load(std::sync::atomic::Ordering::SeqCst),
                usize::from(!committed)
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn movements_never_merge_legacy_completion_ownership() {
        let value = json!({"ctx":{"request_id":"sample","listener":"PUBLIC","human":false},"now":"2026-01-01T00:00:00+09:00","kind":"credit","amount":10,"target_account_no":"123","reason":"LOAN_DISBURSEMENT","product_domain":"loans","product_ref":"contract","idempotency_key":"key","caller_kind":"PRODUCT_SERVICE","caller_id":"Loans-1"});
        let command: movements::MovementCommand = serde_json::from_value(value.clone()).unwrap();
        let mut record = value;
        for key in ["ctx", "now", "caller_kind", "caller_id"] {
            record.as_object_mut().unwrap().remove(key);
        }
        record["occurred_at"] = json!("2026-01-01T00:00:00+09:00");
        record["status"] = json!("DONE");
        record["version"] = json!(1);
        record["balances_after"] = json!({});
        for status in [StatusCode::OK, StatusCode::CONFLICT] {
            let outcome = if status.is_success() {
                json!({"record": record, "replayed": false})
            } else {
                Value::Null
            };
            let rpc = Router::new().route(
                MOVEMENTS_PATH,
                post(move || {
                    let outcome = outcome.clone();
                    async move {
                        (
                            status,
                            Json(json!({
                                "outcome": outcome, "statement_count": 3,
                                "completion_committed": true
                            })),
                        )
                    }
                }),
            );
            let (client, server) = mock_client(rpc).await;
            for typed in [false, true] {
                let stats = RequestStats::default();
                let success = if typed {
                    client
                        .post_movement_typed("sample", &stats, &command, "token")
                        .await
                        .is_ok()
                } else {
                    client
                        .post_movement("sample", &stats, &command, "token")
                        .await
                        .is_ok()
                };
                assert_eq!(success, status.is_success());
                assert!(!stats.lock().unwrap().completion_committed);
                assert_eq!(stats.lock().unwrap().count, 3);
            }
            server.abort();
        }
    }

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

fn validate_readiness_response(key: &str, nonce: &str, body: &Value) -> Result<(), DbError> {
    if body["ok"] == true
        && body["proof"]
            .as_str()
            .is_some_and(|proof| verify_readiness(Some(key), nonce, proof, true))
    {
        Ok(())
    } else {
        Err(DbError::Busy)
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    #[test]
    fn rejects_unsigned_wrong_key_and_replayed_responses() {
        let nonce = "a".repeat(64);
        let body = serde_json::json!({"ok": true, "proof": readiness_proof("key", &nonce, true)});
        assert!(validate_readiness_response("key", &nonce, &body).is_ok());
        assert!(validate_readiness_response("other", &nonce, &body).is_err());
        assert!(validate_readiness_response("key", &"b".repeat(64), &body).is_err());
        assert!(
            validate_readiness_response("key", &nonce, &serde_json::json!({"ok":true})).is_err()
        );
    }
}
