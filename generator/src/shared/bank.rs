mod channels;
mod customer;
mod internal;
mod mydata;
mod operations;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use std::borrow::Cow;

use reqwest::{Client, RequestBuilder, header};
use serde_json::{Value, json};
use thiserror::Error;
use ulid::{Generator, Ulid};

use operations::Operation;

static ULIDS: Mutex<Generator> = Mutex::new(Generator::new());
const ALNUM: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

pub fn new_ulid() -> String {
    ULIDS
        .lock()
        .expect("ULID generator lock poisoned")
        .generate()
        .expect("ULID randomness exhausted")
        .to_string()
}

pub fn atm_idempotency_key() -> String {
    new_ulid().split_off(6)
}

pub fn bank_tran_id() -> String {
    bank_tran_id_with_client_code("M2026SALTG")
}

pub fn bank_tran_id_with_client_code(client_code: &str) -> String {
    let client_code: String = client_code.chars().take(10).collect();
    let mut id = format!("{client_code:0<10}U");
    let mut suffix = Ulid::new().random().to_be_bytes().into_iter().skip(6);
    for _ in 0..9 {
        let byte = loop {
            match suffix.next() {
                Some(byte) if byte < 252 => break byte,
                Some(_) => {}
                None => suffix = Ulid::new().random().to_be_bytes().into_iter().skip(6),
            }
        };
        id.push(char::from(ALNUM[usize::from(byte) % ALNUM.len()]));
    }
    id
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Context {
    pub ip: String,
    pub region: String,
    pub device: String,
}

impl Context {
    pub fn new(
        ip: impl Into<String>,
        region: impl Into<String>,
        device: impl Into<String>,
    ) -> Self {
        Self {
            ip: ip.into(),
            region: region.into(),
            device: device.into(),
        }
    }
}

#[derive(Debug, Error)]
pub enum BankError {
    #[error("bank returned {status}: {body}")]
    Http {
        status: u16,
        body: Value,
        retry_after: bool,
    },
    #[error(transparent)]
    Transport(#[from] reqwest::Error),
    #[error("bank returned {status} with invalid JSON: {source}")]
    Decode {
        status: u16,
        source: serde_json::Error,
    },
    #[error("bank response field {0} is missing or invalid")]
    Field(&'static str),
}

impl BankError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } | Self::Decode { status, .. } => Some(*status),
            Self::Transport(error) => error.status().map(|status| status.as_u16()),
            Self::Field(_) => None,
        }
    }

    pub fn maintenance_rejected(&self) -> bool {
        matches!(self, Self::Http { status: 503, body, retry_after: true } if body["rsp_code"] == "A0013")
    }

    pub fn body(&self) -> Option<&Value> {
        match self {
            Self::Http { body, .. } => Some(body),
            _ => None,
        }
    }
}

pub type BankResponse = (u16, Value);

#[derive(Clone)]
pub struct BankClient {
    provision: Arc<tokio::sync::Mutex<()>>,
    terminals: Arc<Mutex<HashMap<String, String>>>,
    sessions: Arc<Mutex<HashMap<String, String>>>,
    http: Client,
    base_url: String,
    clock_timeout: Duration,
    retry_503: u32,
    retry_backoff: Duration,
}

impl BankClient {
    pub fn new(base_url: &str) -> Self {
        Self::with_options(
            base_url,
            Duration::from_secs(30),
            Duration::from_secs(180),
            5,
            Duration::from_millis(250),
        )
        .expect("failed to initialize HTTP client")
    }

    pub fn with_options(
        base_url: &str,
        timeout: Duration,
        clock_timeout: Duration,
        retry_503: u32,
        retry_backoff: Duration,
    ) -> Result<Self, BankError> {
        Ok(Self {
            provision: Default::default(),
            terminals: Default::default(),
            sessions: Default::default(),
            http: Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            clock_timeout,
            retry_503,
            retry_backoff,
        })
    }

    fn request(
        &self,
        operation: &Operation,
        path: Option<&str>,
        request_id: Option<&str>,
        token: Option<&str>,
        ctx: Option<&Context>,
    ) -> RequestBuilder {
        let path = path.unwrap_or(operation.path);
        let mut request = self
            .http
            .request(operation.method.clone(), format!("{}{path}", self.base_url))
            .header(
                "X-Request-Id",
                request_id
                    .filter(|id| !id.is_empty())
                    .map_or_else(new_ulid, str::to_owned),
            );
        if let Ok(secret) = std::env::var("SALTATION_SIM_TOKEN") {
            request = request.header("X-Sim-Token", secret);
        }
        if operation.path.starts_with("/internal/v1/")
            && let Ok(secret) = std::env::var("SALTATION_INTERNAL_TOKEN")
        {
            request = request.header("X-Internal-Token", secret);
        }
        if let Some(token) = token.filter(|token| !token.is_empty()) {
            request = request.bearer_auth(token);
        }
        if let Some(ctx) = ctx {
            request = request
                .header("X-Sim-Ip", &ctx.ip)
                .header("X-Sim-Region", &ctx.region)
                .header("X-Sim-Device", &ctx.device);
        }
        request
    }

    async fn send(
        &self,
        operation: Operation,
        request: RequestBuilder,
    ) -> Result<BankResponse, BankError> {
        let request = request.build()?;
        let max_retries = if operation.statuses.contains(&503)
            || operation.path.starts_with("/internal/v1/seed/")
        {
            0
        } else {
            self.retry_503
        };
        let mut delay = self.retry_backoff;
        for attempt in 0..=max_retries {
            let response = self
                .http
                .execute(request.try_clone().expect("buffered bank request"))
                .await?;
            let status = response.status().as_u16();
            let has_retry_after = response.headers().contains_key(header::RETRY_AFTER);
            let content = response.bytes().await?;
            if status != 503 || has_retry_after || attempt == max_retries {
                let body = if content.is_empty() {
                    json!({})
                } else {
                    serde_json::from_slice(&content)
                        .map_err(|source| BankError::Decode { status, source })?
                };
                return if operation.statuses.contains(&status) {
                    Ok((status, body))
                } else {
                    Err(BankError::Http {
                        status,
                        body,
                        retry_after: has_retry_after,
                    })
                };
            }
            tokio::time::sleep(delay).await;
            delay = delay.saturating_mul(2);
        }
        unreachable!()
    }
}

fn transaction_id(key: Option<&str>) -> Cow<'_, str> {
    key.map_or_else(|| Cow::Owned(bank_tran_id()), Cow::Borrowed)
}

fn truncate(value: &str, limit: usize) -> &str {
    value
        .char_indices()
        .nth(limit)
        .map_or(value, |(end, _)| &value[..end])
}

fn access_token(body: &Value) -> Result<String, BankError> {
    body["access_token"]
        .as_str()
        .map(str::to_owned)
        .ok_or(BankError::Field("access_token"))
}
