use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use saltation_detect::{
    api,
    evidence::{Detector, Event, Kind, aggregate},
    gateway::LlmGateway,
    mock,
    store::{AlertStore, InMemoryAlertStore},
    supervisor::{
        Clock,
        Phase::{self, *},
        Profile::{self, *},
        RuntimeBackend, Supervisor,
    },
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering::SeqCst},
};
use tokio::sync::Notify;
use tower::ServiceExt;

#[derive(Default, Clone)]
struct Time(Arc<(AtomicU64, Notify)>);
impl Time {
    fn advance(&self, n: u64) {
        self.0.0.fetch_add(n, SeqCst);
        self.0.1.notify_waiters();
    }
}
impl Clock for Time {
    fn now_ms(&self) -> u64 {
        self.0.0.load(SeqCst)
    }
    async fn wait_until(&self, deadline: u64) {
        loop {
            let changed = self.0.1.notified();
            if self.now_ms() >= deadline {
                return;
            }
            changed.await;
        }
    }
}
#[derive(Default)]
struct Gpu {
    active: Option<Profile>,
    loads: Vec<Profile>,
    fail_release: bool,
    fail_load: bool,
    fail_probe: u8,
    hang: bool,
    calls: usize,
}
#[derive(Default)]
struct Fake {
    gpu: Mutex<Gpu>,
    started: Notify,
    finish: Notify,
}
impl RuntimeBackend for ArcFake {
    async fn stop_and_verify(&self) -> Result<(), &'static str> {
        let mut g = self.0.gpu.lock().unwrap();
        if g.fail_release {
            return Err("release");
        }
        g.active = None;
        Ok(())
    }
    async fn load_and_probe(&self, p: Profile) -> Result<(), &'static str> {
        {
            let mut g = self.0.gpu.lock().unwrap();
            assert_eq!(g.active, None, "GPU overlap");
            assert_ne!(p, Idle);
            g.loads.push(p);
            if std::mem::take(&mut g.fail_load) {
                return Err("load");
            }
            g.active = Some(p);
            if g.fail_probe > 0 {
                g.fail_probe -= 1;
                return Err("probe");
            }
            if !g.hang {
                return Ok(());
            }
        }
        self.0.started.notify_one();
        std::future::pending().await
    }
    async fn dispatch(&self, p: Profile, v: Value) -> Result<Value, &'static str> {
        {
            let mut g = self.0.gpu.lock().unwrap();
            assert_eq!(g.active, Some(p));
            g.calls += 1;
        }
        if v == "block" {
            self.0.started.notify_one();
            self.0.finish.notified().await
        }
        if v == "fail" {
            return Err("dispatch");
        }
        Ok(v)
    }
}
struct ArcFake(Arc<Fake>);
struct Rig {
    r: Arc<Supervisor<ArcFake, Time>>,
    time: Time,
    f: Arc<Fake>,
    app: Router,
}
impl Rig {
    fn new(p: Profile) -> Self {
        let time = Time::default();
        let f = Arc::new(Fake::default());
        let r = Supervisor::new(ArcFake(f.clone()), time.clone(), p, 7);
        let app = r.router("key".into());
        Self { r, time, f, app }
    }
    fn gpu(&self) -> std::sync::MutexGuard<'_, Gpu> {
        self.f.gpu.lock().unwrap()
    }
    fn phase(&self) -> Phase {
        self.r.status().state
    }
    async fn settle(&self) {
        for _ in 0..10 {
            if !self.r.step().await {
                return;
            }
        }
        panic!("unstable")
    }
    async fn http(&self, method: &str, path: &str, body: Value, code: u16) -> Value {
        let req = Request::builder()
            .method(method)
            .uri(format!("/runtime/{path}"))
            .header("authorization", "Bearer key")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), code, "{method} {path}");
        let bytes = to_bytes(res.into_body(), 8192).await.unwrap();
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    }
    fn body(&self) -> Value {
        json!({"boot_epoch":7,"generation":self.r.status().generation,"count":1})
    }
    async fn put(&self, id: &str, code: u16) {
        self.http("PUT", &format!("batches/{id}"), self.body(), code)
            .await;
    }
    async fn end(&self) {
        self.http("DELETE", "batches/a", Value::Null, 204).await;
    }
    async fn recover(&self) {
        self.http("POST", "recheck", Value::Null, 202).await;
        self.settle().await;
    }
    async fn layout(&self) {
        self.settle().await;
        self.put("a", 202).await;
        self.settle().await;
        assert_eq!(self.phase(), LayoutReady);
    }
    async fn infer(&self, p: Profile, id: Option<&str>) -> Result<Value, StatusCode> {
        self.r
            .infer(p, 7, self.r.status().generation, id, json!("ok"))
            .await
    }
    async fn block(&self, p: Profile) {
        let r = self.r.clone();
        let caller = tokio::spawn(async move {
            let s = r.status();
            r.infer(p, 7, s.generation, s.batch_id.as_deref(), json!("block"))
                .await
        });
        self.f.started.notified().await;
        caller.abort();
        let _ = caller.await;
        assert_eq!(self.r.status().in_flight, 1);
    }
}

#[tokio::test]
async fn lifecycle_ownership_and_auth() {
    let t = Rig::new(Decision);
    assert_eq!(t.phase(), Reconcile);
    let req = Request::get("/runtime/status").body(Body::empty()).unwrap();
    assert_eq!(t.app.clone().oneshot(req).await.unwrap().status(), 401);
    t.settle().await;
    assert_eq!(
        t.http("GET", "status", Value::Null, 200).await["state"],
        "DecisionReady"
    );
    let original = t.body();
    for (key, value, code) in [
        ("count", 0, 400),
        ("count", 5, 400),
        ("boot_epoch", 8, 409),
        ("generation", 0, 409),
        ("command", 1, 400),
    ] {
        let mut b = original.clone();
        b[key] = json!(value);
        t.http("PUT", "batches/a", b, code).await;
    }
    t.put("a", 202).await;
    t.put("a", 202).await;
    t.put("b", 409).await;
    for state in [DrainDecision, Empty, LoadLayout] {
        assert_eq!(t.phase(), state);
        assert!(t.r.step().await);
    }
    assert_eq!(t.phase(), LayoutReady);
    t.http("PUT", "batches/a", original, 202).await;
    t.end().await;
    t.end().await;
    for state in [DrainLayout, Empty, RestoreDecision] {
        assert_eq!(t.phase(), state);
        assert!(t.r.step().await);
    }
    assert_eq!(t.phase(), DecisionReady);
    assert_eq!(t.r.status().restore_count, 1);
    t.time.advance(59999);
    t.put("b", 409).await;
    t.time.advance(1);
    t.put("a", 409).await;
    t.put("b", 202).await;
    t.settle().await;
    t.http("DELETE", "batches/a", Value::Null, 409).await;
    assert_eq!(t.r.status().batch_id.as_deref(), Some("b"));
    assert_eq!(t.phase(), LayoutReady);
    t.http("DELETE", "batches/b", Value::Null, 204).await;
    t.settle().await;
    assert_eq!(
        t.gpu().loads,
        [Decision, Layout, Decision, Layout, Decision]
    );
}

#[tokio::test]
async fn admission_and_drain() {
    let t = Rig::new(Decision);
    t.settle().await;
    let gen_id = t.r.status().generation;
    for (epoch, g) in [(6, gen_id), (7, gen_id - 1)] {
        assert_eq!(
            t.r.infer(Decision, epoch, g, None, Value::Null)
                .await
                .unwrap_err(),
            409
        );
    }
    t.block(Decision).await;
    assert_eq!(t.infer(Decision, None).await.unwrap_err(), 409);
    t.put("a", 202).await;
    t.time.advance(9999);
    t.settle().await;
    assert_eq!(t.phase(), DrainDecision);
    t.f.finish.notify_one();
    while t.r.status().in_flight != 0 {
        tokio::task::yield_now().await
    }
    assert_eq!(t.infer(Decision, None).await.unwrap_err(), 409);
    t.settle().await;
    for token in [None, Some("wrong")] {
        assert_eq!(t.infer(Layout, token).await.unwrap_err(), 409);
    }
    assert_eq!(t.infer(Layout, Some("a")).await.unwrap(), "ok");
    assert_eq!(t.infer(Layout, Some("a")).await.unwrap_err(), 409);
    assert_eq!(t.gpu().calls, 2);
    t.end().await;
    t.settle().await;
    assert_eq!(
        t.r.infer(Decision, 7, t.r.status().generation, None, json!("fail"))
            .await
            .unwrap_err(),
        503
    );
    assert_eq!(t.r.status().in_flight, 0);
}

#[tokio::test]
async fn forced_exit_requires_verification() {
    for p in [Decision, Layout] {
        let t = Rig::new(Decision);
        t.settle().await;
        if p == Layout {
            t.layout().await
        }
        t.block(p).await;
        if p == Layout {
            t.end().await
        } else {
            t.put("a", 202).await
        }
        t.time.advance(9999);
        t.settle().await;
        assert_eq!(t.gpu().active, Some(p));
        t.gpu().fail_release = true;
        t.time.advance(1);
        t.settle().await;
        assert_eq!(t.phase(), Degraded);
        assert_eq!(t.r.status().in_flight, 1);
        t.put("b", 409).await;
        t.recover().await;
        assert_eq!(t.phase(), Degraded);
        t.gpu().fail_release = false;
        t.recover().await;
        assert_eq!(t.phase(), DecisionReady);
        assert_eq!(t.r.status().in_flight, 0);
    }
}

#[tokio::test]
async fn deadlines_and_idle() {
    for renew in [false, true] {
        let t = Rig::new(Idle);
        t.layout().await;
        t.http("POST", "batches/b/heartbeat", Value::Null, 409)
            .await;
        if renew {
            for _ in 0..10 {
                t.time.advance(29000);
                t.http("POST", "batches/a/heartbeat", Value::Null, 204)
                    .await;
            }
            assert_eq!(t.r.status().lease_expiry_ms, 300000);
            t.time.advance(10000);
        } else {
            t.time.advance(30000)
        }
        t.http("POST", "batches/a/heartbeat", Value::Null, 409)
            .await;
        assert_eq!(t.infer(Layout, Some("a")).await.unwrap_err(), 409);
        t.settle().await;
        assert_eq!(t.phase(), Empty);
        assert!(t.r.status().batch_id.is_none());
        assert_eq!(t.gpu().active, None);
    }
}

#[tokio::test]
async fn failed_layout_disables_until_verified_recheck() {
    for probe in [false, true] {
        let t = Rig::new(Decision);
        t.settle().await;
        if probe {
            t.gpu().fail_probe = 1
        } else {
            t.gpu().fail_load = true
        }
        t.put("a", 202).await;
        t.settle().await;
        assert_eq!(t.phase(), DecisionReady);
        assert!(t.r.status().layout_disabled);
        assert_eq!(
            t.r.status().last_error,
            Some(if probe { "probe" } else { "load" })
        );
        t.time.advance(60000);
        t.put("b", 409).await;
        t.gpu().fail_probe = 1;
        t.recover().await;
        assert_eq!(t.phase(), Degraded);
        assert!(t.r.status().layout_disabled);
        t.recover().await;
        assert!(!t.r.status().layout_disabled);
        t.put("b", 202).await;
        t.settle().await;
        assert_eq!(t.phase(), LayoutReady);
    }
}

#[tokio::test]
async fn restore_retry_requires_clear_gpu() {
    for (failures, blocked) in [(1, false), (2, false), (1, true)] {
        let t = Rig::new(Decision);
        t.layout().await;
        t.end().await;
        t.gpu().fail_probe = failures;
        t.settle().await;
        assert_eq!(t.phase(), RestoreDecision);
        assert_eq!(t.gpu().active, None);
        t.time.advance(29999);
        t.settle().await;
        assert_eq!(t.gpu().loads.len(), 3);
        t.gpu().fail_release = blocked;
        t.time.advance(1);
        t.settle().await;
        assert_eq!(t.gpu().loads.len(), if blocked { 3 } else { 4 });
        if blocked || failures == 2 {
            assert_eq!(t.phase(), Degraded);
            t.time.advance(60000);
            t.settle().await;
            assert_eq!(t.phase(), Degraded);
            assert_eq!(t.infer(Decision, None).await.unwrap_err(), 409);
            t.gpu().fail_release = false;
            t.recover().await;
        }
        assert_eq!(t.phase(), DecisionReady);
    }
}

#[tokio::test]
async fn hung_boot_probe_is_bounded() {
    let t = Rig::new(Decision);
    t.gpu().hang = true;
    let r = t.r.clone();
    let job = tokio::spawn(async move { r.step().await });
    t.f.started.notified().await;
    t.time.advance(30000);
    job.await.unwrap();
    assert_eq!(t.phase(), Degraded);
    assert_eq!(t.r.status().last_error, Some("load timeout"));
    t.gpu().hang = false;
    t.recover().await;
    assert_eq!(t.phase(), DecisionReady);
}

#[tokio::test]
async fn driver_restores_after_lease_expiry() {
    let t = Rig::new(Decision);
    t.layout().await;
    let driver = tokio::spawn(t.r.clone().run());
    tokio::task::yield_now().await;
    t.time.advance(30000);
    for _ in 0..20 {
        if t.phase() == DecisionReady {
            break;
        }
        tokio::task::yield_now().await;
    }
    driver.abort();
    assert_eq!(t.phase(), DecisionReady);
    assert_eq!(t.gpu().loads, [Decision, Layout, Decision]);
}

#[tokio::test]
async fn external_gateways_leave_gpu_untouched() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, mock::router("success"))
            .await
            .unwrap()
    });
    let t = Rig::new(Decision);
    t.settle().await;
    let before = t.r.status().generation;
    for gateway in [LlmGateway::Mock, LlmGateway::OpenAIResponses(addr)] {
        let detector =
            Detector::load("../bank/crates/saltation-ids/tests/fixtures/minimal").unwrap();
        let events = [Event {
            sensor: "secret".into(),
            source_host: "192.0.2.1".into(),
            observed_ms: 1,
            kind: Kind::Alert { sid: Some(42) },
        }];
        let mut store = InMemoryAlertStore::default();
        let id = store
            .upsert(
                detector
                    .score(&aggregate(&events).unwrap()[0], 60000, &[], &[])
                    .unwrap(),
            )
            .alert_id
            .clone();
        let app = api::with_gateway(Arc::new(store), gateway).merge(t.app.clone());
        let req = Request::post(format!("/v1/alerts/{id}/surface-requests"))
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        let body: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(body["state"], "complete", "{body}");
        assert_eq!(t.phase(), DecisionReady);
        assert_eq!(t.r.status().generation, before);
        assert_eq!(t.gpu().loads, [Decision]);
        assert_eq!(t.gpu().calls, 0);
    }
    server.abort();
}
