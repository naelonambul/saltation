use axum::{
    Json, Router,
    extract::{Path, Request},
    http::{StatusCode as Code, header::AUTHORIZATION},
    middleware::{self, Next},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, task::JoinHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Profile {
    Decision,
    Layout,
    Idle,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Phase {
    Reconcile,
    DecisionReady,
    DrainDecision,
    Empty,
    LoadLayout,
    LayoutReady,
    DrainLayout,
    RestoreDecision,
    Degraded,
}
use Phase::*;
use Profile::*;

pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
    fn wait_until(&self, deadline: u64) -> impl Future<Output = ()> + Send {
        tokio::time::sleep(Duration::from_millis(
            deadline.saturating_sub(self.now_ms()),
        ))
    }
}
impl Clock for Instant {
    fn now_ms(&self) -> u64 {
        self.elapsed().as_millis() as u64
    }
}

type Outcome<T = ()> = Result<T, &'static str>;
pub trait RuntimeBackend: Send + Sync + 'static {
    /// Success certifies child exit and GPU release, including partially loaded children.
    fn stop_and_verify(&self) -> impl Future<Output = Outcome> + Send;
    /// Verify the pinned manifest and synthetic probe before reporting readiness.
    fn load_and_probe(&self, profile: Profile) -> impl Future<Output = Outcome> + Send;
    fn dispatch(
        &self,
        profile: Profile,
        input: Value,
    ) -> impl Future<Output = Outcome<Value>> + Send;
}

#[derive(Clone, Serialize, Debug)]
pub struct Status {
    pub state: Phase,
    pub boot_epoch: u64,
    pub generation: u64,
    pub active_profile: Profile,
    pub in_flight: u8,
    pub batch_id: Option<String>,
    pub lease_expiry_ms: u64,
    pub hard_deadline_ms: u64,
    pub cooldown_until_ms: u64,
    pub layout_disabled: bool,
    pub restore_count: u64,
    pub last_error: Option<&'static str>,
    pub remaining: u8,
}
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Batch {
    boot_epoch: u64,
    generation: u64,
    count: u8,
}

struct Control {
    status: Status,
    accepted: Option<Batch>,
    used: HashSet<String>,
    ending: bool,
    drain_until: u64,
    retry_at: Option<u64>,
    task: Option<JoinHandle<()>>,
}
impl Control {
    fn live(&self, now: u64) -> bool {
        !self.ending && now < self.status.lease_expiry_ms && self.status.state != Degraded
    }
    fn end(&mut self, now: u64) {
        self.ending = true;
        if self.status.state == LayoutReady {
            self.status.state = DrainLayout;
            self.drain_until = now + 10_000;
        }
    }
    fn baseline_ready(&mut self, baseline: Profile, now: u64) {
        let s = &mut self.status;
        if s.batch_id.take().is_some() && baseline == Decision {
            s.cooldown_until_ms = now + 60_000;
            s.restore_count += 1;
        }
        s.active_profile = baseline;
        s.state = if baseline == Decision {
            DecisionReady
        } else {
            Empty
        };
        s.generation += 1;
        s.remaining = 0;
        s.lease_expiry_ms = 0;
        s.hard_deadline_ms = 0;
        self.accepted = None;
        self.retry_at = None;
        self.ending = false;
    }
    fn fault(&mut self, error: &'static str) {
        self.status.last_error = Some(error);
        self.status.state = Degraded;
    }
}

pub struct Supervisor<B, C> {
    backend: B,
    clock: C,
    baseline: Profile,
    control: Mutex<Control>,
    driver: tokio::sync::Mutex<()>,
}
impl<B: RuntimeBackend, C: Clock> Supervisor<B, C> {
    pub fn new(backend: B, clock: C, baseline: Profile, boot_epoch: u64) -> Arc<Self> {
        assert_ne!(baseline, Layout);
        Arc::new(Self {
            backend,
            clock,
            baseline,
            driver: Default::default(),
            control: Mutex::new(Control {
                status: Status {
                    state: Reconcile,
                    boot_epoch,
                    generation: 0,
                    active_profile: Idle,
                    in_flight: 0,
                    batch_id: None,
                    lease_expiry_ms: 0,
                    hard_deadline_ms: 0,
                    cooldown_until_ms: 0,
                    layout_disabled: false,
                    restore_count: 0,
                    last_error: None,
                    remaining: 0,
                },
                accepted: None,
                used: HashSet::new(),
                ending: false,
                drain_until: 0,
                retry_at: None,
                task: None,
            }),
        })
    }
    pub fn status(&self) -> Status {
        self.control.lock().unwrap().status.clone()
    }
    fn accept(&self, id: String, b: Batch) -> Code {
        if !(1..=4).contains(&b.count)
            || id.len() > 64
            || !id
                .bytes()
                .all(|x| x.is_ascii_alphanumeric() || b"-_".contains(&x))
        {
            return Code::BAD_REQUEST;
        }
        let mut c = self.control.lock().unwrap();
        let now = self.clock.now_ms();
        let s = &c.status;
        if s.batch_id.as_ref() == Some(&id) && c.accepted.as_ref() == Some(&b) && c.live(now) {
            return Code::ACCEPTED;
        }
        if s.batch_id.is_some()
            || !matches!(s.state, DecisionReady | Empty)
            || s.layout_disabled
            || now < s.cooldown_until_ms
            || s.boot_epoch != b.boot_epoch
            || s.generation != b.generation
            || !c.used.insert(id.clone())
        {
            return Code::CONFLICT;
        }
        c.accepted = Some(b);
        c.drain_until = now + 10_000;
        c.status.remaining = c.accepted.as_ref().unwrap().count;
        let s = &mut c.status;
        s.batch_id = Some(id);
        s.lease_expiry_ms = now + 30_000;
        s.hard_deadline_ms = now + 300_000;
        s.state = if self.baseline == Decision {
            DrainDecision
        } else {
            LoadLayout
        };
        Code::ACCEPTED
    }
    fn update(&self, id: String, heartbeat: bool) -> Code {
        let mut c = self.control.lock().unwrap();
        let now = self.clock.now_ms();
        if c.status.batch_id.as_ref() != Some(&id) {
            return Code::CONFLICT;
        }
        if heartbeat {
            if !c.live(now) {
                return Code::CONFLICT;
            }
            c.status.lease_expiry_ms = (now + 30_000).min(c.status.hard_deadline_ms);
        } else {
            c.end(now)
        }
        Code::NO_CONTENT
    }

    pub async fn infer(
        self: &Arc<Self>,
        profile: Profile,
        epoch: u64,
        generation: u64,
        batch: Option<&str>,
        input: Value,
    ) -> Result<Value, Code> {
        let job = {
            let mut c = self.control.lock().unwrap();
            let s = &c.status;
            let allowed = match profile {
                Decision => s.state == DecisionReady && batch.is_none(),
                Layout => {
                    s.state == LayoutReady
                        && batch.is_some()
                        && batch == s.batch_id.as_deref()
                        && s.remaining > 0
                        && c.live(self.clock.now_ms())
                }
                Idle => false,
            };
            if !allowed || epoch != s.boot_epoch || generation != s.generation || s.in_flight != 0 {
                return Err(Code::CONFLICT);
            }
            c.status.in_flight = 1;
            if profile == Layout {
                c.status.remaining -= 1;
            }
            let this = self.clone();
            // Request cancellation must not release the slot while the child is still working.
            let (send, recv) = oneshot::channel();
            let task = tokio::spawn(async move {
                let result = this.backend.dispatch(profile, input).await;
                let mut c = this.control.lock().unwrap();
                if c.status.generation != generation {
                    return;
                }
                c.task = None;
                c.status.in_flight = 0;
                let _ = send.send(result.map_err(|_| Code::SERVICE_UNAVAILABLE));
            });
            c.task = Some(task);
            recv
        };
        job.await.unwrap_or(Err(Code::SERVICE_UNAVAILABLE))
    }

    async fn clear(&self) -> bool {
        let task = self.control.lock().unwrap().task.take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        let result = tokio::select! {
            result=self.backend.stop_and_verify()=>result,
            _=self.clock.wait_until(self.clock.now_ms()+10_000)=>Err("release timeout"),
        };
        let mut c = self.control.lock().unwrap();
        if let Err(error) = result {
            c.fault(error);
            return false;
        }

        c.status.in_flight = 0;
        c.status.generation += 1;
        c.status.active_profile = Idle;
        true
    }

    /// Advance one transition. Only the lifecycle driver spans backend awaits.
    pub async fn step(&self) -> bool {
        let _driver = self.driver.lock().await;
        let phase = {
            let mut c = self.control.lock().unwrap();
            let now = self.clock.now_ms();
            if c.status.batch_id.is_some() && !c.live(now) {
                c.end(now)
            }
            match c.status.state {
                DecisionReady | LayoutReady | Degraded => return false,
                DrainDecision | DrainLayout if c.status.in_flight != 0 && now < c.drain_until => {
                    return false;
                }
                Empty => {
                    if c.status.batch_id.is_none() {
                        return false;
                    }
                    if !c.ending {
                        c.status.state = LoadLayout
                    } else if self.baseline == Idle {
                        c.baseline_ready(Idle, now)
                    } else {
                        c.status.state = RestoreDecision
                    }
                    return true;
                }
                LoadLayout if c.ending => {
                    c.status.state = Empty;
                    return true;
                }
                RestoreDecision if c.retry_at.is_some_and(|at| now < at) => return false,
                phase => phase,
            }
        };
        if matches!(phase, DrainDecision | DrainLayout | Reconcile) {
            if !self.clear().await {
                return false;
            }
            if phase != Reconcile {
                self.control.lock().unwrap().status.state = Empty;
                return true;
            }
        }
        let retry = phase == RestoreDecision && self.control.lock().unwrap().retry_at.is_some();
        if retry && !self.clear().await {
            return false;
        }
        let target = if phase == LoadLayout {
            Layout
        } else {
            self.baseline
        };
        let loaded = if target == Idle {
            Ok(())
        } else {
            tokio::select! {
                result=self.backend.load_and_probe(target)=>result,
                _=self.clock.wait_until(self.clock.now_ms()+30_000)=>Err("load timeout"),
            }
        };
        if let Err(error) = loaded {
            {
                let mut c = self.control.lock().unwrap();
                c.status.last_error = Some(error);
                if target == Layout {
                    c.status.layout_disabled = true;
                    c.ending = true
                }
            }
            if !self.clear().await {
                return false;
            }
            let mut c = self.control.lock().unwrap();
            match phase {
                LoadLayout => c.status.state = Empty,
                RestoreDecision if c.retry_at.is_none() => {
                    c.retry_at = Some(self.clock.now_ms() + 30_000)
                }
                _ => c.fault(error),
            }
        } else {
            let mut c = self.control.lock().unwrap();
            let now = self.clock.now_ms();
            if target == Layout {
                c.status.active_profile = Layout;
                c.status.generation += 1;
                c.status.state = LayoutReady;
                if !c.live(now) {
                    c.end(now)
                }
            } else {
                if phase == Reconcile {
                    c.status.layout_disabled = false;
                    c.status.last_error = None;
                }
                c.baseline_ready(target, now);
            }
        }
        true
    }

    pub async fn run(self: Arc<Self>) {
        loop {
            while self.step().await {}
            self.clock.wait_until(self.clock.now_ms() + 50).await;
        }
    }

    fn recheck(&self) -> Code {
        let mut c = self.control.lock().unwrap();
        let s = &c.status;
        let disabled_baseline = s.in_flight == 0
            && s.layout_disabled
            && matches!(s.state, DecisionReady | Empty)
            && s.batch_id.is_none();
        if s.state != Degraded && !disabled_baseline {
            return Code::CONFLICT;
        }
        c.status.state = Reconcile;
        c.ending = true;
        Code::ACCEPTED
    }

    pub fn router(self: &Arc<Self>, token: String) -> Router {
        assert!(!token.trim().is_empty());
        let auth = format!("Bearer {token}");
        let status = self.clone();
        let accept = self.clone();
        let delete = self.clone();
        let heartbeat = self.clone();
        let check = self.clone();
        type Body = Result<Json<Batch>, axum::extract::rejection::JsonRejection>;
        let batches = put(move |Path(id): Path<String>, body: Body| async move {
            match body {
                Ok(Json(b)) => accept.accept(id, b),
                Err(_) => Code::BAD_REQUEST,
            }
        })
        .delete(move |Path(id): Path<String>| async move { delete.update(id, false) });
        let renew = post(move |Path(id): Path<String>| async move { heartbeat.update(id, true) });
        let guard = middleware::from_fn(move |req: Request, next: Next| {
            let ok = req
                .headers()
                .get(AUTHORIZATION)
                .is_some_and(|v| v == auth.as_str());
            async move {
                if ok {
                    Ok(next.run(req).await)
                } else {
                    Err(Code::UNAUTHORIZED)
                }
            }
        });
        Router::new()
            .route(
                "/runtime/status",
                get(move || async move { Json(status.status()) }),
            )
            .route("/runtime/batches/{id}", batches)
            .route("/runtime/batches/{id}/heartbeat", renew)
            .route(
                "/runtime/recheck",
                post(move || async move { check.recheck() }),
            )
            .layer(guard)
    }
}
