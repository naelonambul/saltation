#![forbid(unsafe_code)]

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Mutex;

const DEFAULT_USERNAME: &str = "iggy";
const DEFAULT_STREAM: &str = "saltation";
const DEFAULT_TOPIC: &str = "bank_events";
const DEFAULT_PARTITIONS: u32 = 4;
const MICROS_PER_SEC: u64 = 1_000_000;
pub const DEFAULT_MESSAGE_EXPIRY_SECS: u64 = 7 * 24 * 60 * 60;
pub const DEFAULT_MESSAGE_EXPIRY_MICROS: u64 = DEFAULT_MESSAGE_EXPIRY_SECS * MICROS_PER_SEC;
pub const DEFAULT_MAX_TOPIC_SIZE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct IggyConfig {
    pub http_url: String,
    pub username: String,
    pub password: String,
    pub stream: String,
    pub topic: String,
    pub partitions_count: u32,
    pub message_expiry_micros: u64,
    pub max_topic_size: u64,
}

fn parse_positive_u64(raw: Option<String>, name: &str, default: u64) -> Result<u64, String> {
    match raw {
        Some(v) if !v.trim().is_empty() => {
            let parsed: u64 = v
                .trim()
                .parse()
                .map_err(|_| format!("{name} must be a positive integer, got {v}"))?;
            if parsed == 0 || parsed == u64::MAX {
                return Err(format!(
                    "{name} must be a finite positive integer less than u64::MAX"
                ));
            }
            Ok(parsed)
        }
        _ => Ok(default),
    }
}

impl IggyConfig {
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    fn from_lookup<F>(lookup: F) -> Result<Option<Self>, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let raw_url = match lookup("IGGY_HTTP_URL") {
            Some(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_owned(),
            _ => return Ok(None),
        };
        let password = match lookup("IGGY_PASSWORD") {
            Some(v) if !v.trim().is_empty() => v,
            _ => {
                return Err("IGGY_PASSWORD must be set when IGGY_HTTP_URL is configured".to_owned());
            }
        };
        let username = lookup("IGGY_USERNAME")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_USERNAME.to_owned());
        let stream = lookup("IGGY_STREAM")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_STREAM.to_owned());
        let topic = lookup("IGGY_TOPIC")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_TOPIC.to_owned());
        let partitions_count = match lookup("IGGY_PARTITIONS") {
            Some(raw) if !raw.trim().is_empty() => {
                let parsed: u32 = raw.trim().parse().map_err(|_| {
                    format!("IGGY_PARTITIONS must be a positive integer, got {raw}")
                })?;
                if parsed == 0 {
                    return Err("IGGY_PARTITIONS must be at least 1".to_owned());
                }
                parsed
            }
            _ => DEFAULT_PARTITIONS,
        };
        let message_expiry_secs = parse_positive_u64(
            lookup("IGGY_MESSAGE_EXPIRY_SECS"),
            "IGGY_MESSAGE_EXPIRY_SECS",
            DEFAULT_MESSAGE_EXPIRY_SECS,
        )?;
        let message_expiry_micros = message_expiry_secs
            .checked_mul(MICROS_PER_SEC)
            .ok_or_else(|| "IGGY_MESSAGE_EXPIRY_SECS overflows microseconds".to_owned())?;
        let max_topic_size = parse_positive_u64(
            lookup("IGGY_MAX_TOPIC_SIZE_BYTES"),
            "IGGY_MAX_TOPIC_SIZE_BYTES",
            DEFAULT_MAX_TOPIC_SIZE_BYTES,
        )?;
        Ok(Some(Self {
            http_url: raw_url,
            username,
            password,
            stream,
            topic,
            partitions_count,
            message_expiry_micros,
            max_topic_size,
        }))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IggyError {
    #[error("iggy http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("iggy {op} failed with HTTP {status}: {body}")]
    Status {
        op: &'static str,
        status: u16,
        body: String,
    },
    #[error("iggy invalid response: {0}")]
    InvalidResponse(&'static str),
}

fn encode_bronze_record(raw_json: &str) -> Result<String, IggyError> {
    let event: Map<String, Value> = serde_json::from_str(raw_json)
        .map_err(|_| IggyError::InvalidResponse("event JSON must be an object"))?;
    let mut bronze = Map::new();
    for field in [
        "schema",
        "event_id",
        "event_type",
        "occurred_at",
        "recorded_at",
        "request_id",
        "session_id",
        "channel",
    ] {
        if let Some(value) = event.get(field).and_then(Value::as_str) {
            bronze.insert(field.to_owned(), Value::from(value));
        }
    }
    let payload = match event.get("payload") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) | None => "{}".to_owned(),
        Some(value) => value.to_string(),
    };
    bronze.insert("payload".to_owned(), Value::String(payload));
    bronze.insert("raw_json".to_owned(), Value::from(raw_json));
    Ok(Value::Object(bronze).to_string())
}

#[derive(Default)]
struct SinkState {
    token: Option<String>,
    ensured: bool,
}

pub struct IggySink {
    config: IggyConfig,
    client: reqwest::Client,
    state: Mutex<SinkState>,
}

#[derive(Serialize)]
struct LoginRequest<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct LoginResponse {
    access_token: AccessToken,
}

#[derive(Deserialize)]
struct AccessToken {
    token: String,
}

#[derive(Serialize)]
struct CreateStreamRequest<'a> {
    name: &'a str,
}

#[derive(Serialize)]
struct CreateTopicRequest<'a> {
    name: &'a str,
    partitions_count: u32,
    compression_algorithm: &'static str,
    message_expiry: u64,
    max_topic_size: u64,
}

#[derive(Deserialize)]
struct TopicDetailsResponse {
    message_expiry: Option<u64>,
    max_topic_size: Option<u64>,
}

#[derive(Serialize)]
struct SendMessagesRequest {
    partitioning: Partitioning,
    messages: Vec<IggyMessage>,
}

#[derive(Serialize)]
struct Partitioning {
    kind: &'static str,
    value: &'static str,
}

#[derive(Serialize)]
struct IggyMessage {
    id: u128,
    payload: String,
}

fn is_already_exists(status: StatusCode, body: &str) -> bool {
    if status == StatusCode::CONFLICT {
        return true;
    }
    if status == StatusCode::BAD_REQUEST {
        let lower = body.to_ascii_lowercase();
        return lower.contains("already_exists") || lower.contains("already exists");
    }
    false
}

fn is_publish_accepted(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT
    )
}

fn is_missing_topology(status: StatusCode, body: &str) -> bool {
    if status == StatusCode::NOT_FOUND {
        return true;
    }
    if status == StatusCode::BAD_REQUEST {
        let lower = body.to_ascii_lowercase();
        return lower.contains("stream_id_not_found")
            || lower.contains("topic_id_not_found")
            || lower.contains("not_found")
            || lower.contains("not found");
    }
    false
}

impl IggySink {
    pub fn new(config: IggyConfig) -> Result<Self, IggyError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            config,
            client,
            state: Mutex::new(SinkState::default()),
        })
    }

    async fn login(&self) -> Result<String, IggyError> {
        let url = format!("{}/users/login", self.config.http_url);
        let resp = self
            .client
            .post(&url)
            .json(&LoginRequest {
                username: &self.config.username,
                password: &self.config.password,
            })
            .send()
            .await?;
        let status = resp.status();
        if status != StatusCode::OK {
            let body = resp.text().await.unwrap_or_default();
            return Err(IggyError::Status {
                op: "login",
                status: status.as_u16(),
                body,
            });
        }
        let parsed: LoginResponse = resp
            .json()
            .await
            .map_err(|_| IggyError::InvalidResponse("login response missing access_token.token"))?;
        if parsed.access_token.token.is_empty() {
            return Err(IggyError::InvalidResponse("empty access token"));
        }
        Ok(parsed.access_token.token)
    }

    async fn ensure_stream(&self, token: &str) -> Result<StatusCode, IggyError> {
        let url = format!("{}/streams", self.config.http_url);
        let resp = self
            .client
            .post(&url)
            .bearer_auth(token)
            .json(&CreateStreamRequest {
                name: &self.config.stream,
            })
            .send()
            .await?;
        let status = resp.status();
        if is_publish_accepted(status) || status == StatusCode::UNAUTHORIZED {
            return Ok(status);
        }
        let body = resp.text().await.unwrap_or_default();
        if is_already_exists(status, &body) {
            return Ok(status);
        }
        Err(IggyError::Status {
            op: "create_stream",
            status: status.as_u16(),
            body,
        })
    }

    async fn verify_existing_topic_retention(&self, token: &str) -> Result<StatusCode, IggyError> {
        let url = format!(
            "{}/streams/{}/topics/{}",
            self.config.http_url, self.config.stream, self.config.topic
        );
        let resp = self.client.get(&url).bearer_auth(token).send().await?;
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            return Ok(status);
        }
        if status != StatusCode::OK {
            let body = resp.text().await.unwrap_or_default();
            return Err(IggyError::Status {
                op: "get_topic",
                status: status.as_u16(),
                body,
            });
        }
        let details: TopicDetailsResponse = resp
            .json()
            .await
            .map_err(|_| IggyError::InvalidResponse("topic details response invalid"))?;
        let expiry = details.message_expiry.unwrap_or(0);
        let max_size = details.max_topic_size.unwrap_or(0);
        if expiry == 0 || expiry == u64::MAX || max_size == 0 || max_size == u64::MAX {
            return Err(IggyError::InvalidResponse(
                "existing topic has unbounded retention",
            ));
        }
        Ok(StatusCode::OK)
    }

    async fn ensure_topic(&self, token: &str) -> Result<StatusCode, IggyError> {
        let url = format!(
            "{}/streams/{}/topics",
            self.config.http_url, self.config.stream
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(token)
            .json(&CreateTopicRequest {
                name: &self.config.topic,
                partitions_count: self.config.partitions_count,
                compression_algorithm: "none",
                message_expiry: self.config.message_expiry_micros,
                max_topic_size: self.config.max_topic_size,
            })
            .send()
            .await?;
        let status = resp.status();
        if is_publish_accepted(status) || status == StatusCode::UNAUTHORIZED {
            return Ok(status);
        }
        let body = resp.text().await.unwrap_or_default();
        if is_already_exists(status, &body) {
            return self.verify_existing_topic_retention(token).await;
        }
        Err(IggyError::Status {
            op: "create_topic",
            status: status.as_u16(),
            body,
        })
    }

    async fn ensure_topology_locked(&self, state: &mut SinkState) -> Result<String, IggyError> {
        if state.token.is_none() {
            state.token = Some(self.login().await?);
        }
        if state.ensured {
            return Ok(state.token.clone().unwrap_or_default());
        }
        let mut token = state.token.clone().unwrap_or_default();
        let stream_status = self.ensure_stream(&token).await?;
        if stream_status == StatusCode::UNAUTHORIZED {
            token = self.login().await?;
            state.token = Some(token.clone());
            let retry_status = self.ensure_stream(&token).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                return Err(IggyError::Status {
                    op: "create_stream",
                    status: retry_status.as_u16(),
                    body: "unauthorized after re-login".to_owned(),
                });
            }
        }
        let topic_status = self.ensure_topic(&token).await?;
        if topic_status == StatusCode::UNAUTHORIZED {
            token = self.login().await?;
            state.token = Some(token.clone());
            let retry_status = self.ensure_topic(&token).await?;
            if retry_status == StatusCode::UNAUTHORIZED {
                return Err(IggyError::Status {
                    op: "create_topic",
                    status: retry_status.as_u16(),
                    body: "unauthorized after re-login".to_owned(),
                });
            }
        }
        state.ensured = true;
        Ok(token)
    }

    async fn post_messages(
        &self,
        token: &str,
        body: &SendMessagesRequest,
    ) -> Result<(StatusCode, String), IggyError> {
        let url = format!(
            "{}/streams/{}/topics/{}/messages",
            self.config.http_url, self.config.stream, self.config.topic
        );
        let resp = self
            .client
            .post(&url)
            .bearer_auth(token)
            .json(body)
            .send()
            .await?;
        let status = resp.status();
        let text = if is_publish_accepted(status) {
            String::new()
        } else {
            resp.text().await.unwrap_or_default()
        };
        Ok((status, text))
    }

    pub async fn publish_batch(&self, rows: &[(String, String)]) -> Result<(), IggyError> {
        if rows.is_empty() {
            return Ok(());
        }
        let body = SendMessagesRequest {
            partitioning: Partitioning {
                kind: "balanced",
                value: "",
            },
            messages: rows
                .iter()
                .map(|(_, json)| {
                    let bronze = encode_bronze_record(json)?;
                    Ok(IggyMessage {
                        id: 0,
                        payload: STANDARD.encode(bronze),
                    })
                })
                .collect::<Result<_, IggyError>>()?,
        };

        let mut state = self.state.lock().await;
        let token = self.ensure_topology_locked(&mut state).await?;
        let (status, resp_body) = self.post_messages(&token, &body).await?;
        if is_publish_accepted(status) {
            return Ok(());
        }
        if status == StatusCode::UNAUTHORIZED {
            let fresh_token = self.login().await?;
            state.token = Some(fresh_token.clone());
            let (retry_status, retry_body) = self.post_messages(&fresh_token, &body).await?;
            if is_publish_accepted(retry_status) {
                return Ok(());
            }
            if is_missing_topology(retry_status, &retry_body) {
                state.ensured = false;
            }
            return Err(IggyError::Status {
                op: "send_messages",
                status: retry_status.as_u16(),
                body: retry_body,
            });
        }
        if is_missing_topology(status, &resp_body) {
            state.ensured = false;
        }
        Err(IggyError::Status {
            op: "send_messages",
            status: status.as_u16(),
            body: resp_body,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    struct MockState {
        logins: AtomicUsize,
        stream_creates: AtomicUsize,
        topic_creates: AtomicUsize,
        stream_conflict: AtomicBool,
        topic_conflict: AtomicBool,
        existing_topic_expiry: AtomicU64,
        existing_topic_max_size: AtomicU64,
        expire_first_message_token: AtomicBool,
        fail_messages_500: AtomicBool,
        return_202_accepted: AtomicBool,
        redirect_messages: AtomicBool,
        topology_missing: AtomicBool,
        active_token: Mutex<String>,
        received: Mutex<Vec<String>>,
        last_topic_body: Mutex<Option<Value>>,
    }

    impl MockState {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                logins: AtomicUsize::new(0),
                stream_creates: AtomicUsize::new(0),
                topic_creates: AtomicUsize::new(0),
                stream_conflict: AtomicBool::new(false),
                topic_conflict: AtomicBool::new(false),
                existing_topic_expiry: AtomicU64::new(DEFAULT_MESSAGE_EXPIRY_MICROS),
                existing_topic_max_size: AtomicU64::new(DEFAULT_MAX_TOPIC_SIZE_BYTES),
                expire_first_message_token: AtomicBool::new(false),
                fail_messages_500: AtomicBool::new(false),
                return_202_accepted: AtomicBool::new(false),
                redirect_messages: AtomicBool::new(false),
                topology_missing: AtomicBool::new(false),
                active_token: Mutex::new(String::new()),
                received: Mutex::new(Vec::new()),
                last_topic_body: Mutex::new(None),
            })
        }
    }

    async fn mock_login(State(state): State<Arc<MockState>>) -> (StatusCode, Json<Value>) {
        let n = state.logins.fetch_add(1, Ordering::SeqCst) + 1;
        let tok = format!("tok-{n}");
        *state.active_token.lock().await = tok.clone();
        (
            StatusCode::OK,
            Json(json!({ "access_token": { "token": tok } })),
        )
    }

    async fn check_auth(state: &MockState, headers: &HeaderMap) -> bool {
        let expected = format!("Bearer {}", *state.active_token.lock().await);
        headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == expected)
    }

    async fn mock_create_stream(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
    ) -> StatusCode {
        if !check_auth(&state, &headers).await {
            return StatusCode::UNAUTHORIZED;
        }
        state.stream_creates.fetch_add(1, Ordering::SeqCst);
        if state.stream_conflict.load(Ordering::SeqCst) {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    }

    async fn mock_create_topic(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> StatusCode {
        if !check_auth(&state, &headers).await {
            return StatusCode::UNAUTHORIZED;
        }
        state.topic_creates.fetch_add(1, Ordering::SeqCst);
        *state.last_topic_body.lock().await = Some(body);
        state.topology_missing.store(false, Ordering::SeqCst);
        if state.topic_conflict.load(Ordering::SeqCst) {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    }

    async fn mock_get_topic(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
    ) -> (StatusCode, Json<Value>) {
        if !check_auth(&state, &headers).await {
            return (StatusCode::UNAUTHORIZED, Json(json!({})));
        }
        (
            StatusCode::OK,
            Json(json!({
                "message_expiry": state.existing_topic_expiry.load(Ordering::SeqCst),
                "max_topic_size": state.existing_topic_max_size.load(Ordering::SeqCst),
            })),
        )
    }

    async fn mock_redirect_target() -> StatusCode {
        StatusCode::OK
    }

    async fn mock_send_messages(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        if state.redirect_messages.load(Ordering::SeqCst) {
            let mut resp = StatusCode::SEE_OTHER.into_response();
            resp.headers_mut()
                .insert(header::LOCATION, HeaderValue::from_static("/redirected"));
            return resp;
        }
        if state.fail_messages_500.load(Ordering::SeqCst) {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        if state.return_202_accepted.load(Ordering::SeqCst) {
            return StatusCode::ACCEPTED.into_response();
        }
        if state
            .expire_first_message_token
            .swap(false, Ordering::SeqCst)
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if !check_auth(&state, &headers).await {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        if state.topology_missing.load(Ordering::SeqCst) {
            return StatusCode::NOT_FOUND.into_response();
        }
        assert_eq!(body["partitioning"]["kind"], "balanced");
        let msgs = body["messages"].as_array().expect("messages array");
        let mut received = state.received.lock().await;
        for m in msgs {
            let encoded = m["payload"].as_str().expect("payload");
            let decoded = STANDARD.decode(encoded).expect("base64");
            received.push(String::from_utf8(decoded).expect("utf8"));
        }
        StatusCode::CREATED.into_response()
    }

    async fn spawn_mock(state: Arc<MockState>) -> String {
        let app = Router::new()
            .route("/users/login", post(mock_login))
            .route("/streams", post(mock_create_stream))
            .route("/streams/{stream}/topics", post(mock_create_topic))
            .route("/streams/{stream}/topics/{topic}", get(mock_get_topic))
            .route(
                "/streams/{stream}/topics/{topic}/messages",
                post(mock_send_messages),
            )
            .route("/redirected", get(mock_redirect_target))
            .with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve");
        });
        format!("http://{addr}")
    }

    fn test_config(url: String) -> IggyConfig {
        IggyConfig {
            http_url: url,
            username: "iggy".to_owned(),
            password: "secret".to_owned(),
            stream: "saltation".to_owned(),
            topic: "bank_events".to_owned(),
            partitions_count: 4,
            message_expiry_micros: DEFAULT_MESSAGE_EXPIRY_MICROS,
            max_topic_size: DEFAULT_MAX_TOPIC_SIZE_BYTES,
        }
    }

    #[test]
    fn bronze_record_rejects_invalid_or_non_object_json() {
        for raw_json in ["{", "[]", "null", "42", r#""event""#] {
            assert!(matches!(
                encode_bronze_record(raw_json),
                Err(IggyError::InvalidResponse("event JSON must be an object"))
            ));
        }
    }

    #[test]
    fn bronze_record_handles_string_null_and_missing_payloads() {
        for (raw_json, expected) in [
            (r#"{"payload":"already encoded"}"#, "already encoded"),
            (r#"{"payload":null}"#, "{}"),
            ("{}", "{}"),
        ] {
            let encoded = encode_bronze_record(raw_json).expect("encode");
            let record: Value = serde_json::from_str(&encoded).expect("Bronze JSON");
            assert_eq!(record["payload"], expected);
        }
    }

    #[tokio::test]
    async fn publishes_bronze_record_with_verbatim_event() {
        let state = MockState::new();
        let url = spawn_mock(state.clone()).await;
        let sink = IggySink::new(test_config(url)).expect("sink");
        let raw_json = r#" { "schema": "saltation.log/1", "event_id": "evt-1", "event_type": "transfer.completed",
            "occurred_at": "2026-11-29T00:00:00Z", "recorded_at": "2026-11-29T00:00:01Z",
            "request_id": "req-1", "session_id": "sess-1", "channel": "MOBILE",
            "device_id": "device-1", "bank_rsp_code": null, "human": true,
            "payload": { "amount": 100 } } "#;
        let rows = [("evt-1".to_owned(), raw_json.to_owned())];

        sink.publish_batch(&rows).await.expect("publish");

        let received = state.received.lock().await;
        assert_eq!(received.len(), 1);
        let record: Value = serde_json::from_str(&received[0]).expect("Bronze JSON");
        assert_eq!(
            record,
            json!({
                "schema": "saltation.log/1",
                "event_id": "evt-1",
                "event_type": "transfer.completed",
                "occurred_at": "2026-11-29T00:00:00Z",
                "recorded_at": "2026-11-29T00:00:01Z",
                "request_id": "req-1",
                "session_id": "sess-1",
                "channel": "MOBILE",
                "payload": r#"{"amount":100}"#,
                "raw_json": raw_json,
            }),
        );
    }

    #[test]
    fn config_from_lookup_validates_env() {
        let empty: HashMap<&str, &str> = HashMap::new();
        assert!(
            IggyConfig::from_lookup(|k| empty.get(k).map(|v| (*v).to_owned()))
                .expect("none")
                .is_none()
        );

        let missing_pw = HashMap::from([("IGGY_HTTP_URL", "http://iggy:3000/")]);
        assert!(IggyConfig::from_lookup(|k| missing_pw.get(k).map(|v| (*v).to_owned())).is_err());

        let zero_expiry = HashMap::from([
            ("IGGY_HTTP_URL", "http://iggy:3000"),
            ("IGGY_PASSWORD", "pw"),
            ("IGGY_MESSAGE_EXPIRY_SECS", "0"),
        ]);
        assert!(IggyConfig::from_lookup(|k| zero_expiry.get(k).map(|v| (*v).to_owned())).is_err());

        let overflow_expiry = HashMap::from([
            ("IGGY_HTTP_URL", "http://iggy:3000"),
            ("IGGY_PASSWORD", "pw"),
            ("IGGY_MESSAGE_EXPIRY_SECS", "18446744073709551615"),
        ]);
        assert!(
            IggyConfig::from_lookup(|k| overflow_expiry.get(k).map(|v| (*v).to_owned())).is_err()
        );

        let zero_size = HashMap::from([
            ("IGGY_HTTP_URL", "http://iggy:3000"),
            ("IGGY_PASSWORD", "pw"),
            ("IGGY_MAX_TOPIC_SIZE_BYTES", "0"),
        ]);
        assert!(IggyConfig::from_lookup(|k| zero_size.get(k).map(|v| (*v).to_owned())).is_err());

        let unlimited_size = HashMap::from([
            ("IGGY_HTTP_URL", "http://iggy:3000"),
            ("IGGY_PASSWORD", "pw"),
            ("IGGY_MAX_TOPIC_SIZE_BYTES", "18446744073709551615"),
        ]);
        assert!(
            IggyConfig::from_lookup(|k| unlimited_size.get(k).map(|v| (*v).to_owned())).is_err()
        );

        let valid = HashMap::from([
            ("IGGY_HTTP_URL", "http://iggy:3000/"),
            ("IGGY_PASSWORD", "pw"),
        ]);
        let cfg = IggyConfig::from_lookup(|k| valid.get(k).map(|v| (*v).to_owned()))
            .expect("valid")
            .expect("some");
        assert_eq!(cfg.http_url, "http://iggy:3000");
        assert_eq!(cfg.username, "iggy");
        assert_eq!(cfg.stream, "saltation");
        assert_eq!(cfg.topic, "bank_events");
        assert_eq!(cfg.partitions_count, 4);
        assert_eq!(cfg.message_expiry_micros, 604_800_000_000);
        assert_eq!(cfg.max_topic_size, DEFAULT_MAX_TOPIC_SIZE_BYTES);
    }

    #[tokio::test]
    async fn publish_500_events_with_bounded_retention_and_idempotent_conflict() {
        let state = MockState::new();
        state.stream_conflict.store(true, Ordering::SeqCst);
        state.topic_conflict.store(true, Ordering::SeqCst);
        let url = spawn_mock(state.clone()).await;
        let sink = IggySink::new(test_config(url)).expect("sink");

        let rows: Vec<(String, String)> = (0..500)
            .map(|i| {
                let id = format!("evt-{i}");
                let json = json!({
                    "schema": "saltation.log/1",
                    "event_id": id,
                })
                .to_string();
                (id, json)
            })
            .collect();

        sink.publish_batch(&rows).await.expect("publish");
        assert_eq!(state.logins.load(Ordering::SeqCst), 1);
        let topic_body = state
            .last_topic_body
            .lock()
            .await
            .clone()
            .expect("topic created");
        assert_eq!(topic_body["message_expiry"].as_u64(), Some(604_800_000_000));
        assert_eq!(
            topic_body["max_topic_size"].as_u64(),
            Some(DEFAULT_MAX_TOPIC_SIZE_BYTES)
        );
        let received = state.received.lock().await;
        assert_eq!(received.len(), 500);
        assert!(received[0].contains("\"saltation.log/1\""));
        assert!(received[499].contains("\"evt-499\""));
    }

    #[tokio::test]
    async fn rejects_existing_topic_with_unbounded_retention() {
        for (expiry, max_size) in [
            (0, DEFAULT_MAX_TOPIC_SIZE_BYTES),
            (u64::MAX, DEFAULT_MAX_TOPIC_SIZE_BYTES),
            (DEFAULT_MESSAGE_EXPIRY_MICROS, 0),
            (DEFAULT_MESSAGE_EXPIRY_MICROS, u64::MAX),
        ] {
            let state = MockState::new();
            state.stream_conflict.store(true, Ordering::SeqCst);
            state.topic_conflict.store(true, Ordering::SeqCst);
            state.existing_topic_expiry.store(expiry, Ordering::SeqCst);
            state
                .existing_topic_max_size
                .store(max_size, Ordering::SeqCst);
            let url = spawn_mock(state).await;
            let sink = IggySink::new(test_config(url)).expect("sink");
            let rows = vec![("evt-1".to_owned(), "{}".to_owned())];
            let err = sink
                .publish_batch(&rows)
                .await
                .expect_err("unbounded existing topic must fail");
            assert!(matches!(err, IggyError::InvalidResponse(_)));
        }
    }

    #[tokio::test]
    async fn reauthenticates_once_on_401() {
        let state = MockState::new();
        state
            .expire_first_message_token
            .store(true, Ordering::SeqCst);
        let url = spawn_mock(state.clone()).await;
        let sink = IggySink::new(test_config(url)).expect("sink");

        let rows = vec![(
            "evt-1".to_owned(),
            json!({"schema": "saltation.log/1", "event_id": "evt-1"}).to_string(),
        )];
        sink.publish_batch(&rows).await.expect("reauth publish");
        assert_eq!(state.logins.load(Ordering::SeqCst), 2);
        assert_eq!(state.received.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn rejects_redirect_202_5xx_and_connection_errors() {
        let state = MockState::new();
        state.redirect_messages.store(true, Ordering::SeqCst);
        let url = spawn_mock(state.clone()).await;
        let sink = IggySink::new(test_config(url)).expect("sink");
        let rows = vec![("evt-1".to_owned(), "{}".to_owned())];
        let err_303 = sink
            .publish_batch(&rows)
            .await
            .expect_err("303 redirect must not be followed into 200 OK");
        assert!(matches!(err_303, IggyError::Status { status: 303, .. }));

        state.redirect_messages.store(false, Ordering::SeqCst);
        state.return_202_accepted.store(true, Ordering::SeqCst);
        let err_202 = sink
            .publish_batch(&rows)
            .await
            .expect_err("202 must not count as durable publish");
        assert!(matches!(err_202, IggyError::Status { status: 202, .. }));

        state.return_202_accepted.store(false, Ordering::SeqCst);
        state.fail_messages_500.store(true, Ordering::SeqCst);
        let err_500 = sink.publish_batch(&rows).await.expect_err("500 must fail");
        assert!(matches!(err_500, IggyError::Status { status: 500, .. }));

        let dead_sink =
            IggySink::new(test_config("http://127.0.0.1:1".to_owned())).expect("dead sink");
        let conn_err = dead_sink
            .publish_batch(&rows)
            .await
            .expect_err("connection refused must fail");
        assert!(matches!(conn_err, IggyError::Http(_)));
    }

    #[tokio::test]
    async fn recreates_topology_after_404_missing_destination() {
        let state = MockState::new();
        let url = spawn_mock(state.clone()).await;
        let sink = IggySink::new(test_config(url)).expect("sink");
        let rows = vec![(
            "evt-1".to_owned(),
            json!({"schema": "saltation.log/1", "event_id": "evt-1"}).to_string(),
        )];

        sink.publish_batch(&rows).await.expect("initial publish");
        assert_eq!(state.stream_creates.load(Ordering::SeqCst), 1);
        assert_eq!(state.topic_creates.load(Ordering::SeqCst), 1);

        state.topology_missing.store(true, Ordering::SeqCst);
        let err = sink
            .publish_batch(&rows)
            .await
            .expect_err("404 must fail first attempt");
        assert!(matches!(err, IggyError::Status { status: 404, .. }));

        sink.publish_batch(&rows)
            .await
            .expect("retry recreates topology and publishes");
        assert_eq!(state.stream_creates.load(Ordering::SeqCst), 2);
        assert_eq!(state.topic_creates.load(Ordering::SeqCst), 2);
        assert_eq!(state.received.lock().await.len(), 2);
    }
}
