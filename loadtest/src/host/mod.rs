mod audit;
mod binding;
mod cgroup;
mod docker;
mod engine;
mod events;
mod resource;

#[cfg(test)]
mod tests;

pub use resource::{capture_resource, classify_resource};

use audit::{Audit, CPU_BUDGET, MEMORY_BUDGET, Schedule};
use binding::{Binding, Targets};
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

#[derive(Default)]
pub struct HostVerifier {
    pub incomplete: Vec<String>,
    pub violations: Vec<String>,
    project: Option<String>,
    classic: bool,
    before: Value,
    audit: Option<Audit>,
    periodic: Option<Periodic>,
    live: Option<JoinHandle<()>>,
    binding: Arc<Mutex<Binding>>,
    closed: bool,
    result: Option<Value>,
}

struct Periodic {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Audit>,
}

impl HostVerifier {
    pub async fn start(edge: Option<&str>) -> Self {
        let project = env::var("SALTATION_VERIFY_PROJECT").ok();
        let socket = env::var_os("SALTATION_VERIFY_DOCKER_SOCKET")
            .map_or_else(|| PathBuf::from("/var/run/docker.sock"), PathBuf::from);
        Self::start_with_edge(project, &socket, Schedule::default(), edge).await
    }

    #[cfg(test)]
    async fn start_at(project: Option<String>, socket: &Path, schedule: Schedule) -> Self {
        Self::start_with_edge(project, socket, schedule, None).await
    }

    async fn start_with_edge(
        project: Option<String>,
        socket: &Path,
        schedule: Schedule,
        edge: Option<&str>,
    ) -> Self {
        let mut verifier = Self::default();
        if edge.is_some() {
            verifier.classic = true;
        }
        if edge.is_some_and(|name| !docker::NAME.is_match(name)) {
            gap(
                &mut verifier.incomplete,
                "Classic qualification requires the exact Docker edge connector name.",
            );
            return verifier;
        }
        let Some(project) = project.filter(|value| docker::PROJECT.is_match(value)) else {
            gap(
                &mut verifier.incomplete,
                "Set SALTATION_VERIFY_PROJECT to the target Compose project.",
            );
            return verifier;
        };
        verifier.project = Some(project.clone());
        if !socket.is_absolute() {
            gap(
                &mut verifier.incomplete,
                "Docker verification requires an absolute Unix socket path.",
            );
            return verifier;
        }
        let Ok(client) = engine::client(socket) else {
            gap(
                &mut verifier.incomplete,
                "Could not establish Docker daemon identity or clock.",
            );
            return verifier;
        };
        let mut audit = Audit::new(client.clone(), project, schedule, edge.map(str::to_owned));
        let Some(since) = audit.establish().await else {
            verifier.incomplete.clone_from(&audit.incomplete);
            verifier.audit = Some(audit);
            return verifier;
        };
        let shared = audit.events.clone().expect("established event state");
        let (ready_tx, ready_rx) = oneshot::channel();
        verifier.live = Some(tokio::spawn(events::collect_live(
            client,
            shared.clone(),
            since,
            ready_tx,
        )));
        if !matches!(timeout(engine::REQUEST_TIMEOUT, ready_rx).await, Ok(Ok(()))) {
            gap(
                &mut audit.incomplete,
                "Docker event stream did not become ready before the baseline.",
            );
        }
        audit.before = audit.snapshot("before").await;
        audit.checkpoint().await;
        verifier.before.clone_from(&audit.before);
        verifier.incomplete.clone_from(&audit.incomplete);
        verifier
            .incomplete
            .extend(shared.lock().unwrap().incomplete.iter().cloned());
        verifier.violations.clone_from(&audit.violations);

        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(audit.periodic(stopped, Arc::clone(&verifier.binding)));
        verifier.periodic = Some(Periodic {
            stop: Some(stop),
            task,
        });
        verifier
    }

    pub fn bind_targets(
        &mut self,
        bank_url: &str,
        metrics_url: &str,
        oracle_dsn: &str,
        oracle_user: &str,
        revision: &str,
    ) -> bool {
        let shape = env::var_os("SALTATION_VERIFY_OCI_SHAPE");
        let parse = if self.classic {
            Targets::parse_classic
        } else {
            Targets::parse
        };
        self.bind(parse(
            bank_url,
            metrics_url,
            oracle_dsn,
            oracle_user,
            revision,
            shape.as_deref(),
        ))
    }

    fn bind(&mut self, targets: Result<Targets, &'static str>) -> bool {
        let targets = match targets {
            Ok(targets) => targets,
            Err(issue) => {
                gap(&mut self.incomplete, issue);
                return false;
            }
        };
        let mut binding = self.binding.lock().unwrap();
        if self.closed
            || binding
                .targets
                .as_ref()
                .is_some_and(|previous| previous != &targets)
        {
            gap(
                &mut self.incomplete,
                "Qualification targets cannot be rebound.",
            );
            return false;
        }
        binding.targets = Some(targets);
        binding.validate(&self.before, "before", &mut self.incomplete)
    }

    async fn stop_periodic(&mut self) {
        if let Some(periodic) = &mut self.periodic {
            if let Some(stop) = periodic.stop.take() {
                let _ = stop.send(());
            }
            match (&mut periodic.task).await {
                Ok(audit) => self.audit = Some(audit),
                Err(_) => gap(
                    &mut self.incomplete,
                    "Docker periodic state and history audit stopped unexpectedly.",
                ),
            }
            self.periodic = None;
        }
    }

    pub async fn close(&mut self) {
        self.stop_periodic().await;
        if let Some(task) = &mut self.live {
            task.abort();
            if let Err(error) = task.await
                && !error.is_cancelled()
            {
                gap(
                    &mut self.incomplete,
                    "Docker verification background collection stopped unexpectedly.",
                );
            }
            self.live = None;
        }
        self.closed = true;
    }

    pub async fn finish(&mut self) -> Value {
        if let Some(result) = &self.result {
            return result.clone();
        }
        let mut after = Value::Null;
        if self.closed {
            gap(
                &mut self.incomplete,
                "Docker verification was closed before the final snapshot.",
            );
        } else {
            self.stop_periodic().await;
            if let Some(audit) = &mut self.audit
                && audit.events.is_some()
            {
                after = audit.snapshot("after").await;
                self.binding
                    .lock()
                    .unwrap()
                    .validate(&after, "after", &mut audit.incomplete);
                audit.checkpoint().await;
            }
        }
        self.close().await;
        let binding = self.binding.lock().unwrap();
        let shape = binding
            .targets
            .as_ref()
            .and_then(|targets| targets.shape.as_deref());
        let mut provenance = json!({
            "source": "docker_engine_unix_socket",
            "project": self.project,
            "daemon_id": null,
            "architecture": "unknown",
            "oci_shape": shape.unwrap_or("unknown"),
            "oci_shape_source": if shape.is_some() { "operator" } else { "unknown" },
            "since_ns": null, "audited_until_ns": null, "history_checkpoints": 0,
            "periodic_state_checks": 0, "live_watermark_ns": null,
            "cpu_budget_vcpu": CPU_BUDGET, "memory_budget_bytes": MEMORY_BUDGET,
        });
        if self.classic {
            provenance["topology"] = json!("classic");
            provenance["cpu_budget_vcpu"] = json!(3.90);
            provenance["memory_budget_bytes"] = json!(cgroup::MEMORY_BUDGET);
        }
        let mut evidence = Vec::new();
        if let Some(mut audit) = self.audit.take() {
            let ids = audit.compare(&after);
            self.violations.append(&mut audit.violations);
            self.incomplete.append(&mut audit.incomplete);
            provenance["daemon_id"] = json!(audit.daemon_id);
            provenance["architecture"] = json!(audit.architecture.as_deref().unwrap_or("unknown"));
            provenance["periodic_state_checks"] = json!(audit.state_checks);
            if let Some(shared) = audit.events {
                let mut events = shared.lock().unwrap();
                self.incomplete.append(&mut events.incomplete);
                evidence = events.evidence(
                    (&audit.project, audit.edge.as_deref()),
                    &self.before,
                    &binding.evidence,
                    &ids,
                    &mut self.violations,
                    &mut self.incomplete,
                );
                provenance["since_ns"] = json!(events.since);
                provenance["audited_until_ns"] = json!(events.audited_until);
                provenance["history_checkpoints"] = json!(events.checkpoints);
                provenance["live_watermark_ns"] = json!(events.watermark);
            }
        }
        self.incomplete.sort();
        self.incomplete.dedup();
        self.violations.sort();
        self.violations.dedup();
        let result = json!({
            "violations": self.violations, "incomplete": self.incomplete,
            "before": self.before, "after": after, "events": evidence,
            "target_binding": binding.evidence, "provenance": provenance,
        });
        self.result = Some(result.clone());
        result
    }
}

impl Drop for HostVerifier {
    fn drop(&mut self) {
        if let Some(periodic) = &self.periodic {
            periodic.task.abort();
        }
        if let Some(task) = &self.live {
            task.abort();
        }
    }
}

fn gap(list: &mut Vec<String>, message: impl Into<String>) {
    let message = message.into();
    if !list.contains(&message) {
        list.push(message);
    }
}
