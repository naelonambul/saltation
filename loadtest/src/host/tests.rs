use super::{
    HostVerifier,
    audit::Schedule,
    binding::Targets,
    capture_resource, classify_resource,
    docker::{
        BANK, CONFIG_HASH_LABEL, CORE, NETWORK_LABEL, ORACLE, PROJECT_LABEL, REVISION_LABEL,
        SERVICE_LABEL,
    },
};
use chrono::DateTime;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{broadcast, oneshot},
    task::JoinHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

const PROJECT: &str = "target";
const BASE: i64 = 1_800_000_000_000_000_000;
const SECRET: &str = "private-credential-should-not-be-in-evidence";
const DATA: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const HASH: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const IMAGE: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REV: &str = "ffffffffffffffffffffffffffffffffffffffff";
const BANK_URL: &str = "http://127.0.0.1:18081";
const METRICS_URL: &str = "http://127.0.0.1:19100";
const DSN: &str = "127.0.0.1:11521/ORCLPDB1";

struct Engine {
    rows: BTreeMap<String, Value>,
    inspect: BTreeMap<String, Value>,
    clock: i64,
    history: Vec<Value>,
    live: broadcast::Sender<Option<Value>>,
    live_requested: bool,
    live_closed: Option<oneshot::Sender<()>>,
    data: BTreeSet<String>,
    image_revision: Value,
    daemon_id: &'static str,
    linux_limits: bool,
    churn_before_replay: bool,
}

impl Engine {
    fn new() -> Self {
        let mut engine = Self {
            rows: BTreeMap::new(),
            inspect: BTreeMap::new(),
            clock: BASE,
            history: Vec::new(),
            live: broadcast::channel(512).0,
            live_requested: false,
            live_closed: None,
            data: BTreeSet::new(),
            image_revision: json!(REV),
            daemon_id: "daemon-1",
            linux_limits: true,
            churn_before_replay: false,
        };
        for service in CORE {
            engine.add(&format!("{PROJECT}-{service}-1"), service);
        }
        engine
    }

    fn id(&self, service: &str) -> String {
        self.rows
            .iter()
            .find(|(_, row)| row["Names"][0] == format!("/{PROJECT}-{service}-1"))
            .unwrap()
            .0
            .clone()
    }

    fn add(&mut self, name: &str, service: &str) -> String {
        let id = format!("{:064x}", self.inspect.len() + 1);
        let labels = json!({ (PROJECT_LABEL): PROJECT, (SERVICE_LABEL): service, (CONFIG_HASH_LABEL): HASH, "private-label": SECRET });
        self.rows.insert(id.clone(), json!({ "Id": id, "Names": [format!("/{name}")], "Labels": labels, "State": "running" }));
        self.inspect.insert(
            id.clone(),
            json!({
                "Id": id, "Name": format!("/{name}"), "Image": IMAGE, "RestartCount": 0,
                "Config": { "Labels": labels, "Env": [format!("PASSWORD={SECRET}")] },
                "HostConfig": { "Memory": 1_073_741_824, "NanoCpus": 300_000_000 },
                "State": {
                    "Running": true, "Status": "running", "OOMKilled": false,
                    "StartedAt": "2026-01-01T00:00:00.123456789Z",
                    "Health": { "Status": "healthy", "Log": [{ "Output": SECRET }] },
                },
            }),
        );
        id
    }

    fn event(&mut self, id: &str, action: &str, deliver: bool) {
        self.clock += 1;
        let row = &self.rows[id];
        let mut attributes = row["Labels"].clone();
        attributes["name"] = json!(row["Names"][0].as_str().unwrap().trim_start_matches('/'));
        let event = json!({
            "Type": "container", "Action": action, "timeNano": self.clock,
            "Actor": { "ID": id, "Attributes": attributes },
        });
        self.history.push(event.clone());
        if deliver {
            self.live.send(Some(event)).unwrap();
        }
    }

    fn churn(&mut self) {
        for _ in 0..256 {
            self.clock += 1;
            self.history
                .push(json!({ "Type": "image", "timeNano": self.clock }));
        }
    }

    fn targets(&mut self) -> (String, String) {
        let bank = self.id("bank");
        let oracle = self.id("oracle");
        self.data.extend([bank.clone(), oracle.clone()]);
        self.inspect.get_mut(&bank).unwrap()["Config"]["Env"]
            .as_array_mut()
            .unwrap()
            .extend([
                json!("SALTATION_DB_CONNECT=oracle:1521/ORCLPDB1"),
                json!("SALTATION_DB_USER=saltation"),
            ]);
        self.inspect.get_mut(&bank).unwrap()["NetworkSettings"] = json!({
            "Ports": { "8080/tcp": [published(18080)], "8081/tcp": [published(18081)], "9100/tcp": [published(19100)] },
            "Networks": { "target_data": { "NetworkID": DATA, "Aliases": ["bank"] } },
        });
        self.inspect.get_mut(&oracle).unwrap()["NetworkSettings"] = json!({
            "Ports": { "1521/tcp": [published(11521)] },
            "Networks": { "target_data": { "NetworkID": DATA, "DNSNames": ["oracle"] } },
        });
        (bank, oracle)
    }

    fn reply(&mut self, path: &str) -> Reply {
        let value = match path {
            "/info" => {
                self.clock += 1_000;
                json!({
                    "ID": self.daemon_id, "OSType": "linux", "Architecture": "aarch64",
                    "MemoryLimit": self.linux_limits, "CpuCfsQuota": true,
                    "SystemTime": DateTime::from_timestamp_nanos(self.clock).to_rfc3339(),
                })
            }
            "/containers/json?all=1" => {
                assert!(self.live_requested);
                json!(self.rows.values().collect::<Vec<_>>())
            }
            "/events?since=1" => {
                if std::mem::take(&mut self.churn_before_replay) {
                    self.churn();
                }
                return Reply::Replay(lines(
                    &self.history[self.history.len().saturating_sub(256)..],
                ));
            }
            _ if path.starts_with("/events?since=1&until=") => {
                let (seconds, nanos) = path.rsplit_once('=').unwrap().1.split_once('.').unwrap();
                let until =
                    seconds.parse::<i64>().unwrap() * 1_000_000_000 + nanos.parse::<i64>().unwrap();
                self.clock = self.clock.max(until);
                let events: Vec<_> = self.history[self.history.len().saturating_sub(256)..]
                    .iter()
                    .filter(|event| event["timeNano"].as_i64().unwrap() <= until)
                    .collect();
                return Reply::Body(lines(&events));
            }
            _ if path.starts_with("/events?since=") => {
                assert!(!path.contains('&'));
                assert!(!self.live_requested);
                self.live_requested = true;
                return Reply::Live(self.live.subscribe(), self.live_closed.take());
            }
            _ if path == format!("/images/{IMAGE}/json") => {
                json!({ "Id": IMAGE, "Config": { "Labels": { (REVISION_LABEL): self.image_revision } } })
            }
            _ if path == format!("/networks/{DATA}") => {
                let members: serde_json::Map<String, Value> =
                    self.data.iter().map(|id| (id.clone(), json!({}))).collect();
                json!({ "Id": DATA, "Labels": { (PROJECT_LABEL): PROJECT, (NETWORK_LABEL): "data" }, "Containers": members })
            }
            _ if path.starts_with("/containers/") && path.ends_with("/json") => {
                self.inspect[path.split('/').nth(2).unwrap()].clone()
            }
            _ => panic!("unexpected Docker request {path}"),
        };
        Reply::Body(value.to_string())
    }
}

fn published(port: u16) -> Value {
    json!({ "HostIp": "127.0.0.1", "HostPort": port.to_string() })
}

fn lines<T: std::fmt::Display>(events: &[T]) -> String {
    events.iter().map(|event| format!("{event}\n")).collect()
}

enum Reply {
    Body(String),
    Replay(String),
    Live(
        broadcast::Receiver<Option<Value>>,
        Option<oneshot::Sender<()>>,
    ),
}

async fn serve(socket: UnixStream, engine: Arc<Mutex<Engine>>) -> std::io::Result<()> {
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    if socket.read_line(&mut line).await? == 0 {
        return Ok(());
    }
    let parts: Vec<_> = line.split_whitespace().collect();
    assert_eq!(parts.first(), Some(&"GET"));
    let reply = engine.lock().unwrap().reply(parts[1]);
    loop {
        line.clear();
        socket.read_line(&mut line).await?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    let streaming = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    match reply {
        Reply::Body(body) => {
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await?;
        }
        Reply::Replay(body) => {
            socket.write_all(streaming).await?;
            if !body.is_empty() {
                write_chunk(&mut socket, &body).await?;
            }
            assert_eq!(socket.read(&mut [0]).await?, 0);
        }
        Reply::Live(mut events, closed) => {
            socket.write_all(streaming).await?;
            let mut byte = [0];
            loop {
                tokio::select! {
                    result = socket.read(&mut byte) => {
                        assert_eq!(result?, 0);
                        break;
                    }
                    event = events.recv() => match event.unwrap() {
                        Some(event) => write_chunk(&mut socket, &format!("{event}\n")).await?,
                        None => {
                            socket.write_all(b"0\r\n\r\n").await?;
                            break;
                        }
                    }
                }
            }
            if let Some(closed) = closed {
                let _ = closed.send(());
            }
        }
    }
    Ok(())
}

async fn write_chunk(socket: &mut BufReader<UnixStream>, body: &str) -> std::io::Result<()> {
    socket
        .write_all(format!("{:x}\r\n{body}\r\n", body.len()).as_bytes())
        .await
}

struct Fixture {
    socket: PathBuf,
    engine: Arc<Mutex<Engine>>,
    listener: JoinHandle<()>,
    closed: Option<oneshot::Receiver<()>>,
}

impl Fixture {
    fn new() -> Self {
        let socket = PathBuf::from(format!("/tmp/salt-host-{}.sock", Uuid::new_v4()));
        let listener = UnixListener::bind(&socket).unwrap();
        let engine = Arc::new(Mutex::new(Engine::new()));
        let (sender, closed) = oneshot::channel();
        engine.lock().unwrap().live_closed = Some(sender);
        let listener = tokio::spawn({
            let engine = Arc::clone(&engine);
            async move {
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        result = listener.accept() => {
                            let (socket, _) = result.unwrap();
                            let engine = Arc::clone(&engine);
                            connections.spawn(async move { let _ = serve(socket, engine).await; });
                        }
                        Some(result) = connections.join_next() => result.unwrap(),
                    }
                }
            }
        });
        Self {
            socket,
            engine,
            listener,
            closed: Some(closed),
        }
    }

    async fn start(&self) -> HostVerifier {
        self.start_with(Duration::from_secs(10)).await
    }

    async fn start_with(&self, checkpoint: Duration) -> HostVerifier {
        HostVerifier::start_at(
            Some(PROJECT.into()),
            &self.socket,
            Schedule {
                checkpoint,
                drain: Duration::from_millis(35),
            },
        )
        .await
    }

    fn edit<T>(&self, update: impl FnOnce(&mut Engine) -> T) -> T {
        update(&mut self.engine.lock().unwrap())
    }

    async fn wait_closed(&mut self) {
        timeout(Duration::from_secs(1), self.closed.take().unwrap())
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.listener.abort();
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn check(result: &Value, key: &str, text: &str) {
    assert!(
        result[key]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains(text)),
        "missing {text:?} in {}",
        result[key]
    );
}

fn bind(verifier: &mut HostVerifier) -> bool {
    verifier.bind_targets(BANK_URL, METRICS_URL, DSN, "saltation", REV)
}

#[tokio::test]
async fn complete_inspection_binds_targets_and_sanitizes_evidence() {
    let mut fixture = Fixture::new();
    let (bank, oracle) = fixture.edit(|engine| {
        let (bank, oracle) = engine.targets();
        engine.inspect.get_mut(&bank).unwrap()["HostConfig"] =
            json!({ "Memory": 1_073_741_824, "CpuQuota": 30_000 });
        (bank, oracle)
    });
    let mut verifier = fixture.start().await;
    assert!(verifier.incomplete.is_empty(), "{:?}", verifier.incomplete);
    assert!(verifier.violations.is_empty());
    assert!(verifier.bind(Targets::parse(
        BANK_URL,
        METRICS_URL,
        DSN,
        "saltation",
        REV,
        Some("VM.Standard.A1.Flex".as_ref())
    )));
    fixture.edit(|engine| engine.event(&bank, "health_status: healthy", true));
    let result = verifier.finish().await;
    assert_eq!(result["incomplete"], json!([]));
    assert_eq!(result["violations"], json!([]));
    for phase in ["before", "after"] {
        assert_eq!(result[phase]["containers"].as_object().unwrap().len(), 8);
        assert_eq!(result[phase]["cpu_limit_vcpu"], 2.4);
        assert_eq!(
            result[phase]["memory_limit_bytes"],
            8u64 * 1024 * 1024 * 1024
        );
        assert_eq!(result[phase]["containers"][BANK]["image_id"], IMAGE);
        assert_eq!(
            result[phase]["containers"][ORACLE]["compose_config_hash"],
            HASH
        );
    }
    assert_eq!(result["target_binding"]["expected_revision"], REV);
    assert_eq!(result["target_binding"]["bank_image_revision"], REV);
    assert_eq!(result["target_binding"]["bank_id"], bank);
    assert_eq!(result["target_binding"]["oracle_id"], oracle);
    assert_eq!(result["target_binding"]["oracle_data_network_id"], DATA);
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
    assert_eq!(result["events"][0]["id"], bank);
    assert_eq!(result["provenance"]["daemon_id"], "daemon-1");
    assert_eq!(result["provenance"]["architecture"], "aarch64");
    assert_eq!(result["provenance"]["oci_shape"], "VM.Standard.A1.Flex");
    assert_eq!(result["provenance"]["oci_shape_source"], "operator");
    assert_eq!(result["provenance"]["history_checkpoints"], 2);
    assert!(!result.to_string().contains(SECRET));
    assert_eq!(verifier.finish().await, result);
    fixture.wait_closed().await;
}

#[tokio::test]
async fn detects_transient_and_inspect_lifecycle_changes() {
    let fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    fixture.edit(|engine| {
        let bank = engine.id("bank");
        let oracle = engine.id("oracle");
        let mongo = engine.id("mongo");
        engine.event(&bank, "oom", false);
        engine.event(&bank, "health_status: unhealthy", true);
        engine.event(&bank, "health_status: healthy", true);
        engine.event(&oracle, "restart", true);
        engine.inspect.get_mut(&oracle).unwrap()["RestartCount"] = json!(1);
        engine.event(&mongo, "destroy", true);
        engine.rows.remove(&mongo);
        let replacement = engine.add("target-mongo-1", "mongo");
        engine.event(&replacement, "create", true);
        let optional = engine.add("target-generator-run-1", "generator");
        engine.event(&optional, "start", true);
        engine.rows.remove(&optional);
    });
    let result = verifier.finish().await;
    assert_eq!(result["incomplete"], json!([]));
    for message in [
        "bank emitted Docker oom",
        "bank emitted Docker health_status: unhealthy",
        "oracle changed restart_count",
        "mongo was replaced",
        "generator emitted Docker start",
    ] {
        check(&result, "violations", message);
    }
}

#[tokio::test]
async fn inventory_requires_known_unique_core_members() {
    let fixture = Fixture::new();
    fixture.edit(|engine| {
        engine.add("target-unknown-1", "unknown");
        engine.add("target-bank-2", "bank");
        engine.rows.remove(&engine.id("mongo"));
        let unlabeled = engine.add("target-other-1", "web");
        engine.rows.get_mut(&unlabeled).unwrap()["Labels"] = json!({});
        let inactive = engine.add("target-loadtest-1", "loadtest");
        engine.rows.get_mut(&inactive).unwrap()["State"] = json!("exited");
    });
    let mut verifier = fixture.start().await;
    let result = verifier.finish().await;
    for phase in ["before", "after"] {
        assert!(result[phase]["cpu_limit_vcpu"].is_null());
        assert!(result[phase]["containers"]["saltation/loadtest"].is_null());
        for message in [
            "unknown Docker project",
            "ambiguous Docker inventory for saltation/bank",
            "missing saltation/mongo",
            "Docker container uses the project name without its Compose label",
        ] {
            check(&result, "incomplete", &format!("{phase}: {message}"));
        }
    }
}

#[tokio::test]
async fn requires_hard_limits_and_checks_health_and_aggregate_budgets() {
    let fixture = Fixture::new();
    fixture.edit(|engine| {
        let bank = engine.id("bank");
        let oracle = engine.id("oracle");
        let mongo = engine.id("mongo");
        let bank_inspect = engine.inspect.get_mut(&bank).unwrap();
        bank_inspect["HostConfig"] = json!({ "Memory": 0, "NanoCpus": 0, "CpusetCpus": "0" });
        bank_inspect["State"]["OOMKilled"] = json!(true);
        engine.inspect.get_mut(&oracle).unwrap()["HostConfig"] =
            json!({ "Memory": 14u64 * 1024 * 1024 * 1024, "NanoCpus": 3_000_000_000u64 });
        engine.inspect.get_mut(&mongo).unwrap()["State"]["Running"] = json!(false);
    });
    let mut verifier = fixture.start().await;
    let result = verifier.finish().await;
    for message in [
        "bank has no hard CPU limit",
        "bank has no hard memory limit",
        "bank has OOMKilled set",
        "mongo is not running",
        "total 4.8 vCPU",
        "14 GiB",
    ] {
        check(&result, "violations", message);
    }
}

#[tokio::test]
async fn unchanged_endpoints_do_not_excuse_updates_or_unknown_events() {
    let fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    fixture.edit(|engine| {
        engine.event(&engine.id("bank"), "update", false);
        let id = engine.add("target-unknown-1", SECRET);
        engine.event(&id, "create", false);
        engine.rows.remove(&id);
    });
    let result = verifier.finish().await;
    assert_eq!(result["violations"], json!([]));
    check(&result, "incomplete", "continuous quotas");
    check(
        &result,
        "incomplete",
        "unknown or ambiguous project membership",
    );
    assert!(!result.to_string().contains(SECRET));
}

#[tokio::test]
async fn ended_live_stream_and_history_eviction_are_incomplete() {
    let mut fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    fixture.edit(|engine| {
        engine.live.send(None).unwrap();
        engine.churn();
    });
    fixture.wait_closed().await;
    let result = verifier.finish().await;
    check(&result, "incomplete", "live event stream ended");
    check(&result, "incomplete", "lost overlap");
}

#[tokio::test]
async fn a_full_ring_with_overlap_is_complete() {
    let fixture = Fixture::new();
    fixture.edit(|engine| {
        engine.history = (1..=300)
            .rev()
            .map(|offset| json!({ "Type": "image", "timeNano": BASE - offset }))
            .collect();
    });
    let mut verifier = fixture.start().await;
    let result = verifier.finish().await;
    assert_eq!(result["incomplete"], json!([]));
}

#[tokio::test]
async fn eviction_after_fenced_cutoff_is_incomplete() {
    let fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    fixture.edit(|engine| {
        engine.event(&engine.id("bank"), "oom", false);
        engine.churn_before_replay = true;
    });
    let result = verifier.finish().await;
    check(&result, "incomplete", "lost overlap");
    assert_eq!(result["provenance"]["history_checkpoints"], 1);
    check(&result, "violations", "bank emitted Docker oom");
}

#[tokio::test]
async fn replay_must_match_live_multiplicity() {
    let fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    fixture.edit(|engine| {
        engine.event(&engine.id("bank"), "oom", true);
        let duplicate = engine.history.last().unwrap().clone();
        engine.live.send(Some(duplicate)).unwrap();
    });
    let result = verifier.finish().await;
    check(
        &result,
        "incomplete",
        "disagreed with the continuous live watermark",
    );
    assert!(!result["provenance"]["live_watermark_ns"].is_null());
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn periodic_check_preserves_unhealthy_state_that_recovers() {
    let fixture = Fixture::new();
    let mut verifier = fixture.start_with(Duration::from_millis(10)).await;
    fixture.edit(|engine| {
        let bank = engine.id("bank");
        engine.inspect.get_mut(&bank).unwrap()["State"]["Health"]["Status"] = json!("unhealthy");
    });
    timeout(Duration::from_secs(2), async {
        loop {
            if fixture.edit(|engine| engine.clock) >= BASE + 1_000_000_000 {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    fixture.edit(|engine| {
        let bank = engine.id("bank");
        engine.inspect.get_mut(&bank).unwrap()["State"]["Health"]["Status"] = json!("healthy");
    });
    let result = verifier.finish().await;
    check(
        &result,
        "violations",
        "periodic: saltation/bank health is unhealthy",
    );
    assert!(
        result["provenance"]["periodic_state_checks"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_eq!(result["after"]["containers"][BANK]["health"], "healthy");
}

#[tokio::test]
async fn close_releases_live_stream_and_invalidates_final_snapshot() {
    let mut fixture = Fixture::new();
    let mut verifier = fixture.start().await;
    verifier.close().await;
    verifier.close().await;
    fixture.wait_closed().await;
    let result = verifier.finish().await;
    check(&result, "incomplete", "closed before the final snapshot");
    assert!(result["after"].is_null());
}

#[tokio::test]
async fn explicit_project_and_absolute_socket_are_required() {
    for (project, socket, issue) in [
        (None, "/var/run/docker.sock", "SALTATION_VERIFY_PROJECT"),
        (
            Some(PROJECT.to_owned()),
            "docker.sock",
            "absolute Unix socket",
        ),
    ] {
        let mut verifier =
            HostVerifier::start_at(project, std::path::Path::new(socket), Schedule::default())
                .await;
        let result = verifier.finish().await;
        check(&result, "incomplete", issue);
        assert!(result["before"].is_null());
    }
}

#[tokio::test]
async fn daemon_identity_and_linux_limit_support_are_checked() {
    let fixture = Fixture::new();
    fixture.edit(|engine| engine.linux_limits = false);
    let mut verifier = fixture.start().await;
    assert!(
        verifier
            .incomplete
            .iter()
            .any(|line| line.contains("Linux CPU quota and memory limit support"))
    );
    fixture.edit(|engine| engine.daemon_id = "another-daemon");
    let result = verifier.finish().await;
    check(
        &result,
        "incomplete",
        "Could not reconcile Docker latest event history",
    );
    assert_eq!(result["provenance"]["daemon_id"], "daemon-1");
}

#[tokio::test]
async fn rejects_mismatched_and_noncanonical_targets() {
    for (bank, metrics, dsn, user, revision) in [
        ("http://127.0.0.1:18080", METRICS_URL, DSN, "saltation", REV),
        ("http://localhost:18081", METRICS_URL, DSN, "saltation", REV),
        (
            "http://127.0.0.1:018081",
            METRICS_URL,
            DSN,
            "saltation",
            REV,
        ),
        (BANK_URL, BANK_URL, DSN, "saltation", REV),
        (
            BANK_URL,
            METRICS_URL,
            "127.0.0.1:11521/OTHER",
            "saltation",
            REV,
        ),
        (
            BANK_URL,
            METRICS_URL,
            "127.0.0.1:11522/ORCLPDB1",
            "saltation",
            REV,
        ),
        (BANK_URL, METRICS_URL, DSN, "different_schema", REV),
        (BANK_URL, METRICS_URL, DSN, "saltation", ""),
        (
            BANK_URL,
            METRICS_URL,
            &format!("{SECRET}@{DSN}"),
            "saltation",
            REV,
        ),
    ] {
        let fixture = Fixture::new();
        fixture.edit(Engine::targets);
        let mut verifier = fixture.start().await;
        assert!(!verifier.bind_targets(bank, metrics, dsn, user, revision));
        let result = verifier.finish().await;
        assert!(!result["incomplete"].as_array().unwrap().is_empty());
        assert!(result["target_binding"].is_null());
        assert!(!result.to_string().contains(SECRET));
    }
}

#[tokio::test]
async fn rejects_unknown_network_members_and_records_transient_changes() {
    let fixture = Fixture::new();
    fixture.edit(Engine::targets);
    let mut verifier = fixture.start().await;
    assert!(bind(&mut verifier));
    fixture.edit(|engine| {
        let foreign = engine.add("foreign", "foreign");
        engine.rows.remove(&foreign);
        engine.data.insert(foreign);
        for action in ["connect", "disconnect"] {
            engine.clock += 1;
            engine.history.push(json!({
                "Type": "network", "Action": action, "timeNano": engine.clock,
                "Actor": { "ID": DATA, "Attributes": { "private-label": SECRET } },
            }));
        }
    });
    let result = verifier.finish().await;
    check(&result, "incomplete", "after: Oracle target is not linked");
    check(&result, "incomplete", "Docker network membership changed");
    assert_eq!(result["events"][0]["action"], "network connect");
    assert_eq!(result["events"][1]["action"], "network disconnect");
    assert!(!result.to_string().contains(SECRET));
}

#[tokio::test]
async fn deployed_revision_must_match_real_image_and_container_label() {
    for (image, container) in [
        (Value::Null, REV),
        (json!("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"), REV),
        (json!(REV), SECRET),
    ] {
        let fixture = Fixture::new();
        fixture.edit(|engine| {
            let (bank, _) = engine.targets();
            engine.image_revision = image;
            engine.inspect.get_mut(&bank).unwrap()["Config"]["Labels"][REVISION_LABEL] =
                json!(container);
        });
        let mut verifier = fixture.start().await;
        assert!(!bind(&mut verifier));
        let result = verifier.finish().await;
        check(&result, "incomplete", "bank image revision");
        assert!(!result.to_string().contains(SECRET));
    }
}

#[tokio::test]
async fn a_bound_target_cannot_be_rebound() {
    let fixture = Fixture::new();
    fixture.edit(Engine::targets);
    let mut verifier = fixture.start().await;
    assert!(bind(&mut verifier));
    assert!(bind(&mut verifier));
    assert!(!verifier.bind_targets(BANK_URL, METRICS_URL, DSN, "other_user", REV));
    let result = verifier.finish().await;
    check(&result, "incomplete", "targets cannot be rebound");
    assert_eq!(result["target_binding"]["bank_host_port"], 18081);
}

#[test]
fn classifies_only_sustained_unambiguous_same_host_pressure() {
    let before = json!({
        "source": "linux_procfs", "boot_id": "same-boot", "monotonic_ns": 1,
        "cpu_total_ticks": 0, "cpu_busy_ticks": 0, "cpu_iowait_ticks": 0,
        "cpu_pressure_usec": 0, "io_pressure_usec": 0, "cpu_cgroup": "/caller",
        "cpu_throttled_periods": 1, "cpu_throttled_usec": 10,
    });
    for (busy, iowait, cpu, io, expected) in [
        (90, 0, 120_000, Some(0), Some("cpu")),
        (30, 25, 0, Some(110_000), Some("disk")),
        (90, 5, 120_000, Some(110_000), Some("unknown")),
        (40, 0, 1, Some(1), Some("unknown")),
        (90, 0, 120_000, None, None),
    ] {
        let mut after = before.clone();
        after["monotonic_ns"] = json!(1_000_000_001);
        after["cpu_total_ticks"] = json!(100);
        after["cpu_busy_ticks"] = json!(busy);
        after["cpu_iowait_ticks"] = json!(iowait);
        after["cpu_pressure_usec"] = json!(cpu);
        after["io_pressure_usec"] = json!(io);
        assert_eq!(classify_resource(&before, &after), expected);
        after["boot_id"] = json!("different-boot");
        assert_eq!(classify_resource(&before, &after), None);
    }
    let mut after = before.clone();
    after["monotonic_ns"] = json!(1_000_000_001);
    after["cpu_total_ticks"] = json!(100);
    after["cpu_busy_ticks"] = json!(55);
    after["cpu_pressure_usec"] = json!(120_000);
    after["cpu_throttled_periods"] = json!(3);
    after["cpu_throttled_usec"] = json!(150_010);
    assert_eq!(classify_resource(&before, &after), Some("cpu"));
    after["cpu_cgroup"] = json!("/unrelated");
    assert_eq!(classify_resource(&before, &after), None);
}

#[test]
fn resource_sample_has_monotonic_clock_and_stable_schema() {
    let before = capture_resource();
    let after = capture_resource();
    assert_eq!(before["source"], "linux_procfs");
    assert!(before["monotonic_ns"].as_u64() <= after["monotonic_ns"].as_u64());
    for field in [
        "boot_id",
        "cpu_total_ticks",
        "cpu_busy_ticks",
        "cpu_iowait_ticks",
        "cpu_pressure_usec",
        "io_pressure_usec",
        "cpu_cgroup",
        "cpu_throttled_periods",
        "cpu_throttled_usec",
    ] {
        assert!(before.get(field).is_some());
    }
}

#[tokio::test]
async fn rejects_competing_compose_dns_alias_and_host_overrides() {
    for host_override in [false, true] {
        let fixture = Fixture::new();
        fixture.edit(|engine| {
            let (bank, _) = engine.targets();
            if host_override {
                engine.inspect.get_mut(&bank).unwrap()["HostConfig"]["ExtraHosts"] =
                    json!(["oracle:192.0.2.1"]);
            } else {
                let mongo = engine.id("mongo");
                engine.data.insert(mongo.clone());
                engine.inspect.get_mut(&mongo).unwrap()["NetworkSettings"] = json!({
                    "Networks": { "target_data": { "NetworkID": DATA, "Aliases": ["oracle"] } },
                });
            }
        });
        let mut verifier = fixture.start().await;
        assert!(!bind(&mut verifier));
        let result = verifier.finish().await;
        check(&result, "incomplete", "Oracle target is not linked");
        assert!(result["target_binding"].is_null());
    }
}

#[tokio::test]
async fn malformed_health_and_cpu_quota_fail_inspection() {
    let fixture = Fixture::new();
    fixture.edit(|engine| {
        let bank = engine.id("bank");
        let oracle = engine.id("oracle");
        engine.inspect.get_mut(&bank).unwrap()["HostConfig"]["CpuQuota"] = json!(50_000);
        let oracle = engine.inspect.get_mut(&oracle).unwrap();
        oracle["Config"]["Healthcheck"]["Test"] = json!(["CMD", SECRET]);
        oracle["State"]["Health"] = Value::Null;
    });
    let mut verifier = fixture.start().await;
    let result = verifier.finish().await;
    check(
        &result,
        "incomplete",
        "before: incomplete Docker inspect evidence for saltation/bank",
    );
    check(
        &result,
        "incomplete",
        "before: incomplete Docker inspect evidence for saltation/oracle",
    );
    assert!(!result.to_string().contains(SECRET));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Linux PSI and cgroup v2 resource counters"]
fn live_linux_resource_samples_include_process_cgroup_and_pressure() {
    let before = capture_resource();
    std::thread::sleep(Duration::from_millis(200));
    let after = capture_resource();
    assert!(
        classify_resource(&before, &after).is_some(),
        "{before} {after}"
    );
}

#[test]
fn classic_inventory_requires_kafka_and_a_named_external_edge() {
    use super::docker::{Candidates, inventory_row, required_members};

    let mut candidates = Candidates::new();
    let mut row = json!({
        "Id": DATA,
        "Names": ["/target-kafka-1"],
        "Labels": { (PROJECT_LABEL): PROJECT, (SERVICE_LABEL): "kafka" },
        "State": "running",
    });
    let edge = Some("private-edge");
    assert!(
        inventory_row(&row, &mut candidates, PROJECT, "before", edge)
            .unwrap()
            .is_none()
    );
    assert!(
        inventory_row(&row, &mut Candidates::new(), PROJECT, "before", None)
            .unwrap()
            .is_some()
    );
    row["Names"] = json!(["/private-edge"]);
    assert!(
        inventory_row(&row, &mut candidates, PROJECT, "before", edge)
            .unwrap()
            .is_some()
    );
    row["Labels"] = json!({});
    assert!(
        inventory_row(&row, &mut candidates, PROJECT, "before", edge)
            .unwrap()
            .is_none()
    );
    assert!(candidates.contains_key("saltation/kafka"));
    assert!(candidates.contains_key("co-tenant/private-edge"));
    assert_eq!(required_members(edge).count(), CORE.len() + 2);
    assert!(required_members(edge).any(|member| member == "saltation/kafka"));
    assert!(required_members(edge).any(|member| member == "co-tenant/private-edge"));
    row["Names"] = json!(["/unknown"]);
    assert!(
        inventory_row(&row, &mut candidates, PROJECT, "before", edge)
            .unwrap()
            .is_some()
    );
    row["State"] = json!("exited");
    assert!(
        inventory_row(&row, &mut candidates, PROJECT, "before", edge)
            .unwrap()
            .is_none()
    );
}
