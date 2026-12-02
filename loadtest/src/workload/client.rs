use std::{collections::HashMap, sync::Mutex, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use chrono::Local;
use futures_util::{StreamExt, TryStreamExt, stream};
use rand::Rng;
use reqwest::{Response, StatusCode, Url, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use ulid::Generator;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const TRANSFER_PATH: &str = "/v2.0/transfer/withdraw/fin_num";
const SEED_BATCH: usize = 100;
const LOGIN_CONCURRENCY: usize = 8;
static REQUEST_IDS: Mutex<Generator> = Mutex::new(Generator::new());

pub(crate) struct Actor {
    pub account_no: String,
    name: String,
    fintech_use_num: String,
    token: String,
    ip: String,
    region: &'static str,
    device: String,
}

#[derive(Clone, Serialize)]
pub(crate) struct Attempt {
    pub request_id: String,
    pub bank_tran_id: String,
    pub sender: String,
    pub receiver: String,
    pub amount: i64,
    pub status: u16,
    pub succeeded: bool,
    pub business_rejection: Option<String>,
    pub elapsed_ms: f64,
}

pub(crate) struct Client {
    bank: Listener,
    metrics: Listener,
    sim_token: String,
    internal_token: String,
}

struct Listener {
    base: Url,
    http: reqwest::Client,
}

impl Listener {
    fn new(base: &str, name: &str, idle_limit: usize) -> Result<Self> {
        let mut base = Url::parse(base).map_err(|_| anyhow!("invalid {name} URL"))?;
        ensure!(
            matches!(base.scheme(), "http" | "https") && base.has_host(),
            "invalid {name} URL"
        );
        base.set_query(None);
        base.set_fragment(None);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(idle_limit)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| anyhow!("{name} HTTP client unavailable"))?;
        Ok(Self { base, http })
    }

    fn url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!("{}{path}", url.path().trim_end_matches('/')));
        url
    }
}

impl Client {
    pub(crate) fn new(bank: &str, metrics: &str) -> Result<Self> {
        Self::with_tokens(
            bank,
            metrics,
            std::env::var("SALTATION_SIM_TOKEN").context("missing SALTATION_SIM_TOKEN")?,
            std::env::var("SALTATION_INTERNAL_TOKEN")
                .context("missing SALTATION_INTERNAL_TOKEN")?,
        )
    }

    pub(super) fn with_tokens(
        bank: &str,
        metrics: &str,
        sim_token: String,
        internal_token: String,
    ) -> Result<Self> {
        ensure!(
            !sim_token.is_empty() && !internal_token.is_empty(),
            "bank tokens must be nonempty"
        );
        Ok(Self {
            sim_token,
            internal_token,
            bank: Listener::new(bank, "bank", 256)?,
            metrics: Listener::new(metrics, "metrics", 20)?,
        })
    }

    fn bank_request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let request = self
            .bank
            .http
            .request(method, self.bank.url(path))
            .header("X-Sim-Token", &self.sim_token);
        if path.starts_with("/internal/v1/") {
            request.header("X-Internal-Token", &self.internal_token)
        } else {
            request
        }
    }

    pub(crate) async fn healthz(&self) -> Result<bool> {
        let response = self
            .bank_request(reqwest::Method::GET, "/healthz")
            .send()
            .await
            .map_err(|_| anyhow!("health check request failed"))?;
        let healthy = response.status() == StatusCode::OK;
        response
            .bytes()
            .await
            .map_err(|_| anyhow!("health check response unreadable"))?;
        Ok(healthy)
    }

    pub(crate) async fn clock_state(&self) -> Result<Value> {
        let response = checked(
            self.bank_request(reqwest::Method::GET, "/internal/v1/clock"),
            "clock state",
        )
        .await?;
        decode(response, "clock state").await
    }

    pub(crate) async fn scrape_metrics(&self) -> Result<String> {
        let response = checked(
            self.metrics.http.get(self.metrics.url("/metrics")),
            "metrics scrape",
        )
        .await?;
        response
            .text()
            .await
            .map_err(|_| anyhow!("metrics response unreadable"))
    }

    pub(super) async fn transfer(
        &self,
        sender: &Actor,
        receiver: &Actor,
        amount: i64,
        end: Instant,
    ) -> Result<Option<(Instant, Attempt)>> {
        let request_id = request_id()?;
        let bank_tran_id = bank_tran_id();
        let request = self
            .bank_request(reqwest::Method::POST, TRANSFER_PATH)
            .header("X-Request-Id", &request_id)
            .bearer_auth(&sender.token)
            .header("X-Sim-Ip", &sender.ip)
            .header("X-Sim-Region", sender.region)
            .header("X-Sim-Device", &sender.device)
            .json(&json!({
                "bank_tran_id": &bank_tran_id,
                "fintech_use_num": sender.fintech_use_num,
                "tran_amt": amount.to_string(),
                "tran_dtime": Local::now().format("%Y%m%d%H%M%S").to_string(),
                "transfer_purpose": "TR",
                "wd_print_content": "LOADTEST",
                "recv_client_name": receiver.name,
                "recv_client_bank_code": "998",
                "recv_client_account_num": receiver.account_no,
            }))
            .build()
            .map_err(|_| anyhow!("transfer request could not be built"))?;
        let started = Instant::now();
        if started >= end {
            return Ok(None);
        }

        let (status, body) = tokio::time::timeout_at(started + REQUEST_TIMEOUT, async {
            let response = self.bank.http.execute(request).await?;
            let status = response.status().as_u16();
            Ok::<_, reqwest::Error>((status, response.bytes().await?))
        })
        .await
        .ok()
        .and_then(Result::ok)
        .map_or((0, None), |(status, bytes)| (status, parse_body(&bytes)));
        let code = body.as_ref().and_then(|body| body["rsp_code"].as_str());
        let bank_code = body
            .as_ref()
            .and_then(|body| body["bank_rsp_code"].as_str());
        let business_rejection = match (status, code, bank_code) {
            (422, Some("A0004"), Some(code @ ("403" | "404" | "405" | "406"))) => {
                Some(code.to_owned())
            }
            _ => None,
        };
        Ok(Some((
            started,
            Attempt {
                request_id,
                bank_tran_id,
                sender: sender.account_no.clone(),
                receiver: receiver.account_no.clone(),
                amount,
                status,
                succeeded: status == 200 && code == Some("A0000"),
                business_rejection,
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            },
        )))
    }
}

async fn checked(request: reqwest::RequestBuilder, operation: &str) -> Result<Response> {
    let response = request
        .send()
        .await
        .map_err(|_| anyhow!("{operation} request failed"))?;
    let status = response.status();
    ensure!(status.is_success(), "{operation} returned HTTP {status}");
    Ok(response)
}

async fn decode<T: serde::de::DeserializeOwned>(response: Response, operation: &str) -> Result<T> {
    let bytes = response
        .bytes()
        .await
        .map_err(|_| anyhow!("{operation} response unreadable"))?;
    let body = parse_body(&bytes).with_context(|| format!("{operation} response invalid"))?;
    serde_json::from_value(body).map_err(|_| anyhow!("{operation} response invalid"))
}

struct SeedActor {
    customer_no: String,
    account_no: String,
    name: String,
    phone: String,
    password: String,
}

#[derive(Deserialize)]
struct SeededAccounts {
    accounts: Vec<SeededAccount>,
}

#[derive(Deserialize)]
struct SeededAccount {
    account_no: String,
    fintech_use_num: String,
}

#[derive(Deserialize)]
struct Login {
    access_token: String,
}

pub(crate) async fn prepare_actors(
    client: &Client,
    count: usize,
    run_tag: u64,
) -> Result<Vec<Actor>> {
    let base = 80_000_000 + (run_tag % 190) * 100_000;
    ensure!(
        (count as u64).checked_add(base).is_some(),
        "actor count overflow"
    );
    let seeds: Vec<_> = (0..count)
        .map(|index| {
            let number = format!("{:08}", base + index as u64);
            SeedActor {
                customer_no: format!("L{number}"),
                account_no: format!("998{number}"),
                name: format!("부하{index:04}"),
                phone: format!("019{number}"),
                password: format!("LtPass!{number}"),
            }
        })
        .collect();

    let mut fintech = HashMap::new();
    for batch in seeds.chunks(SEED_BATCH) {
        let customers: Vec<_> = batch
            .iter()
            .map(|actor| {
                json!({
                    "customer_no": actor.customer_no,
                    "name": actor.name,
                    "phone": actor.phone,
                    "address": "서울",
                    "customer_type": "INDIVIDUAL",
                    "password": actor.password,
                })
            })
            .collect();
        checked(
            client
                .bank_request(reqwest::Method::POST, "/internal/v1/seed/customers")
                .header("X-Request-Id", request_id()?)
                .json(&json!({ "customers": customers })),
            "customer seeding",
        )
        .await?
        .bytes()
        .await
        .map_err(|_| anyhow!("customer seeding response unreadable"))?;

        let accounts: Vec<_> = batch
            .iter()
            .map(|actor| {
                json!({
                    "customer_no": actor.customer_no,
                    "account_no": actor.account_no,
                    "atm_pin": "1234",
                    "opening_balance": 100_000_000,
                })
            })
            .collect();
        let response = checked(
            client
                .bank_request(reqwest::Method::POST, "/internal/v1/seed/accounts")
                .header("X-Request-Id", request_id()?)
                .json(&json!({ "accounts": accounts })),
            "account seeding",
        )
        .await?;
        let seeded: SeededAccounts = decode(response, "account seeding").await?;
        fintech.extend(
            seeded
                .accounts
                .into_iter()
                .map(|account| (account.account_no, account.fintech_use_num)),
        );
    }

    let fintech = &fintech;
    let mut logged_in: Vec<_> = stream::iter(seeds.into_iter().enumerate().map(|(index, actor)| async move {
        let ip = format!("198.51.100.{}", (index % 250) + 1);
        let region = "KR-11";
        let device = format!("lt-dev-{}", actor.customer_no);
        let response = checked(
            client.bank_request(reqwest::Method::POST, "/v2.0/ext/auth/login")
                .header("X-Request-Id", request_id()?)
                .header("X-Sim-Ip", &ip)
                .header("X-Sim-Region", region)
                .header("X-Sim-Device", &device)
                .json(&json!({ "phone": actor.phone, "password": actor.password, "device_id": device })),
            "actor login",
        )
        .await?;
        let login: Login = decode(response, "actor login").await?;
        let fintech_use_num = fintech.get(&actor.account_no).context("seed response omitted an actor account")?;
        Ok::<_, anyhow::Error>((index, Actor {
            account_no: actor.account_no,
            name: actor.name,
            fintech_use_num: fintech_use_num.clone(),
            token: login.access_token,
            ip,
            region,
            device,
        }))
    }))
    .buffer_unordered(LOGIN_CONCURRENCY)
    .try_collect()
    .await?;
    logged_in.sort_unstable_by_key(|(index, _)| *index);
    Ok(logged_in.into_iter().map(|(_, actor)| actor).collect())
}

fn request_id() -> Result<String> {
    let mut generator = REQUEST_IDS
        .lock()
        .map_err(|_| anyhow!("request ID generator unavailable"))?;
    let id = generator
        .generate()
        .map_err(|_| anyhow!("request ID unavailable"))?;
    Ok(id.to_string())
}

fn bank_tran_id() -> String {
    const ALNUM: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut random = rand::rng();
    let mut id = String::from("M2026LTSTGU");
    for _ in 0..9 {
        id.push(char::from(ALNUM[random.random_range(0..ALNUM.len())]));
    }
    id
}
fn parse_body(bytes: &[u8]) -> Option<Value> {
    let decoded = match bytes {
        [0, 0, 0xfe, 0xff, ..] => decode_utf32(&bytes[4..], u32::from_be_bytes),
        [0xff, 0xfe, 0, 0, ..] => decode_utf32(&bytes[4..], u32::from_le_bytes),
        [0xfe, 0xff, ..] => decode_utf16(&bytes[2..], u16::from_be_bytes),
        [0xff, 0xfe, ..] => decode_utf16(&bytes[2..], u16::from_le_bytes),
        [0, 0, _, _, ..] => decode_utf32(bytes, u32::from_be_bytes),
        [_, 0, 0, 0, ..] => decode_utf32(bytes, u32::from_le_bytes),
        [0, _, ..] => decode_utf16(bytes, u16::from_be_bytes),
        [_, 0, ..] => decode_utf16(bytes, u16::from_le_bytes),
        _ => {
            let utf8 = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
            return serde_json::from_slice(utf8).ok();
        }
    }?;
    serde_json::from_str(&decoded).ok()
}

fn decode_utf16(bytes: &[u8], word: fn([u8; 2]) -> u16) -> Option<String> {
    let (units, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    char::decode_utf16(units.iter().copied().map(word))
        .map(Result::ok)
        .collect()
}

fn decode_utf32(bytes: &[u8], word: fn([u8; 4]) -> u32) -> Option<String> {
    let (units, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return None;
    }
    units
        .iter()
        .copied()
        .map(word)
        .map(char::from_u32)
        .collect()
}
