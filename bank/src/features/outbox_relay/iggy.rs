use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

const DEFAULT_USERNAME: &str = "iggy";
const DEFAULT_STREAM: &str = "saltation";
const DEFAULT_TOPIC: &str = "bank_events";
const DEFAULT_PARTITIONS: u32 = 4;

#[derive(Debug, Clone)]
pub struct IggyConfig {
    pub http_url: String,
    pub username: String,
    pub password: String,
    pub stream: String,
    pub topic: String,
    pub partitions_count: u32,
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
        Ok(Some(Self {
            http_url: raw_url,
            username,
            password,
            stream,
            topic,
            partitions_count,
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

impl IggySink {
    pub fn new(config: IggyConfig) -> Result<Self, IggyError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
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
        if !status.is_success() {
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
        if status.is_success() || status == StatusCode::UNAUTHORIZED {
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
                message_expiry: 0,
                max_topic_size: 0,
            })
            .send()
            .await?;
        let status = resp.status();
        if status.is_success() || status == StatusCode::UNAUTHORIZED {
            return Ok(status);
        }
        let body = resp.text().await.unwrap_or_default();
        if is_already_exists(status, &body) {
            return Ok(status);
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
        let text = if status.is_success() {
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
                .map(|(_, json)| IggyMessage {
                    id: 0,
                    payload: STANDARD.encode(json.as_bytes()),
                })
                .collect(),
        };

        let mut state = self.state.lock().await;
        let token = self.ensure_topology_locked(&mut state).await?;
        let (status, resp_body) = self.post_messages(&token, &body).await?;
        if status.is_success() {
            return Ok(());
        }
        if status == StatusCode::UNAUTHORIZED {
            let fresh_token = self.login().await?;
            state.token = Some(fresh_token.clone());
            let (retry_status, retry_body) = self.post_messages(&fresh_token, &body).await?;
            if retry_status.is_success() {
                return Ok(());
            }
            return Err(IggyError::Status {
                op: "send_messages",
                status: retry_status.as_u16(),
                body: retry_body,
            });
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    struct MockState {
        logins: AtomicUsize,
        stream_conflict: AtomicBool,
        topic_conflict: AtomicBool,
        expire_first_message_token: AtomicBool,
        fail_messages_500: AtomicBool,
        active_token: Mutex<String>,
        received: Mutex<Vec<String>>,
    }

    impl MockState {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                logins: AtomicUsize::new(0),
                stream_conflict: AtomicBool::new(false),
                topic_conflict: AtomicBool::new(false),
                expire_first_message_token: AtomicBool::new(false),
                fail_messages_500: AtomicBool::new(false),
                active_token: Mutex::new(String::new()),
                received: Mutex::new(Vec::new()),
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
        if state.stream_conflict.load(Ordering::SeqCst) {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    }

    async fn mock_create_topic(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
    ) -> StatusCode {
        if !check_auth(&state, &headers).await {
            return StatusCode::UNAUTHORIZED;
        }
        if state.topic_conflict.load(Ordering::SeqCst) {
            StatusCode::CONFLICT
        } else {
            StatusCode::CREATED
        }
    }

    async fn mock_send_messages(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> StatusCode {
        if state.fail_messages_500.load(Ordering::SeqCst) {
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        if state
            .expire_first_message_token
            .swap(false, Ordering::SeqCst)
        {
            return StatusCode::UNAUTHORIZED;
        }
        if !check_auth(&state, &headers).await {
            return StatusCode::UNAUTHORIZED;
        }
        assert_eq!(body["partitioning"]["kind"], "balanced");
        let msgs = body["messages"].as_array().expect("messages array");
        let mut received = state.received.lock().await;
        for m in msgs {
            let encoded = m["payload"].as_str().expect("payload");
            let decoded = STANDARD.decode(encoded).expect("base64");
            received.push(String::from_utf8(decoded).expect("utf8"));
        }
        StatusCode::CREATED
    }

    async fn spawn_mock(state: Arc<MockState>) -> String {
        let app = Router::new()
            .route("/users/login", post(mock_login))
            .route("/streams", post(mock_create_stream))
            .route("/streams/{stream}/topics", post(mock_create_topic))
            .route(
                "/streams/{stream}/topics/{topic}/messages",
                post(mock_send_messages),
            )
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
        }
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
    }

    #[tokio::test]
    async fn publish_500_events_and_idempotent_conflict() {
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
        let received = state.received.lock().await;
        assert_eq!(received.len(), 500);
        assert!(received[0].contains("\"saltation.log/1\""));
        assert!(received[499].contains("\"evt-499\""));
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
    async fn propagates_5xx_and_connection_errors() {
        let state = MockState::new();
        state.fail_messages_500.store(true, Ordering::SeqCst);
        let url = spawn_mock(state).await;
        let sink = IggySink::new(test_config(url)).expect("sink");
        let rows = vec![("evt-1".to_owned(), "{}".to_owned())];
        let err = sink.publish_batch(&rows).await.expect_err("500 must fail");
        assert!(matches!(err, IggyError::Status { status: 500, .. }));

        let dead_sink =
            IggySink::new(test_config("http://127.0.0.1:1".to_owned())).expect("dead sink");
        let conn_err = dead_sink
            .publish_batch(&rows)
            .await
            .expect_err("connection refused must fail");
        assert!(matches!(conn_err, IggyError::Http(_)));
    }
}
