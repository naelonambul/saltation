use std::time::Duration;

use axum::extract::{FromRequestParts, State};
use axum::http::{StatusCode, request::Parts};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::app::AppState;
use crate::features::accounts::core::{
    self, AccountBalance, CustomerAccounts, HistoryPage, HistoryRead,
};
use crate::shared::db::DbError;
use crate::shared::telemetry::RequestStats;

const CORE_TOKEN_HEADER: &str = "x-core-token";
const REQUEST_ID_HEADER: &str = "x-request-id";

const LIST_PATH: &str = "/core/v1/accounts/list";
const BALANCE_PATH: &str = "/core/v1/accounts/balance";
const HISTORY_PATH: &str = "/core/v1/accounts/history";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/core/v1/healthz", get(healthz))
        .route(LIST_PATH, post(list))
        .route(BALANCE_PATH, post(balance))
        .route(HISTORY_PATH, post(history))
}

struct CoreToken;

impl FromRequestParts<AppState> for CoreToken {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, StatusCode> {
        let token = parts
            .headers
            .get(CORE_TOKEN_HEADER)
            .and_then(|value| value.to_str().ok());
        match state.core_rpc_token.as_deref() {
            Some(expected) if token == Some(expected) => Ok(Self),
            _ => Err(StatusCode::UNAUTHORIZED),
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

fn db_status(error: DbError) -> StatusCode {
    match error {
        DbError::Busy => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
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

#[derive(Clone)]
pub struct CoreClient {
    client: reqwest::Client,
    base_url: String,
    token: String,
}

impl CoreClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, DbError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(transport_error)?;
        Ok(Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            token: token.into(),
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
