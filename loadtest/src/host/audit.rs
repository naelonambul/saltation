use super::{
    binding::Binding,
    cgroup,
    docker::{self, BANK, Containers, CpuRatio},
    engine,
    events::{self, Events, Shared},
    gap,
};
use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::oneshot, time::sleep};

pub(super) const CPU_BUDGET: i128 = 4;
pub(super) const MEMORY_BUDGET: i128 = 14 * 1024 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Schedule {
    pub(super) checkpoint: Duration,
    pub(super) drain: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            checkpoint: Duration::from_secs(10),
            drain: Duration::from_millis(500),
        }
    }
}

pub(super) struct Audit {
    pub(super) client: Client,
    pub(super) project: String,
    pub(super) edge: Option<String>,
    pub(super) before: Value,
    pub(super) incomplete: Vec<String>,
    pub(super) violations: Vec<String>,
    pub(super) daemon_id: Option<String>,
    pub(super) architecture: Option<String>,
    pub(super) state_checks: u64,
    pub(super) events: Option<Shared>,
    pub(super) schedule: Schedule,
}

impl Audit {
    pub(super) fn new(
        client: Client,
        project: String,
        schedule: Schedule,
        edge: Option<String>,
    ) -> Self {
        Self {
            client,
            project,
            edge,
            before: Value::Null,
            incomplete: Vec::new(),
            violations: Vec::new(),
            daemon_id: None,
            architecture: None,
            state_checks: 0,
            events: None,
            schedule,
        }
    }

    pub(super) async fn establish(&mut self) -> Option<i64> {
        match self.daemon_time().await {
            Ok(since) => {
                self.events = Some(Arc::new(Mutex::new(Events::new(since))));
                Some(since)
            }
            Err(_) => {
                gap(
                    &mut self.incomplete,
                    "Could not establish Docker daemon identity or clock.",
                );
                None
            }
        }
    }

    async fn daemon_time(&mut self) -> Result<i64> {
        let info = engine::get(&self.client, "/info").await?;
        let id = docker::matching(&info["ID"], &docker::DAEMON_ID)
            .context("unavailable Docker daemon ID")?;
        if let Some(previous) = &self.daemon_id {
            ensure!(previous == id);
        } else {
            self.daemon_id = Some(id.to_owned());
        }
        let architecture = docker::matching(&info["Architecture"], &docker::NAME);
        if let Some(previous) = &self.architecture {
            ensure!(Some(previous.as_str()) == architecture);
        } else {
            self.architecture = architecture.map(str::to_owned);
        }
        if info["OSType"] != "linux" || info["MemoryLimit"] != true || info["CpuCfsQuota"] != true {
            gap(
                &mut self.incomplete,
                "Docker daemon did not confirm Linux CPU quota and memory limit support.",
            );
        }
        Ok(docker::timestamp(&info["SystemTime"])?.try_into()?)
    }

    pub(super) async fn checkpoint(&mut self) {
        if self.checkpoint_history().await.is_err() {
            gap(
                &mut self.incomplete,
                "Could not reconcile Docker latest event history through a checkpoint.",
            );
        }
    }

    async fn checkpoint_history(&mut self) -> Result<()> {
        let events = self.events.clone().context("missing Docker event state")?;
        let previous = events.lock().unwrap().audited_until;
        let cutoff = self.daemon_time().await?;
        let deadline = cutoff
            .checked_add(events::FENCE_NS)
            .context("invalid Docker clock")?;
        let fenced = events::fenced(&self.client, &events, deadline).await?;
        ensure!(self.daemon_time().await? >= deadline && cutoff >= previous);
        events::reconcile(&self.client, &events, cutoff, &fenced, self.schedule.drain).await
    }

    pub(super) async fn periodic(
        mut self,
        mut stop: oneshot::Receiver<()>,
        binding: Arc<Mutex<Binding>>,
    ) -> Self {
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => return self,
                _ = async {
                    sleep(self.schedule.checkpoint).await;
                    let snapshot = self.snapshot("periodic").await;
                    self.compare(&snapshot);
                    self.state_checks += 1;
                    binding.lock().unwrap().validate(&snapshot, "periodic", &mut self.incomplete);
                    self.checkpoint().await;
                } => {}
            }
        }
    }

    async fn inventory(&mut self, phase: &str) -> Result<docker::Candidates> {
        let list = engine::get(&self.client, "/containers/json?all=1").await?;
        let mut candidates = BTreeMap::new();
        for row in list.as_array().context("invalid Docker inventory")? {
            if let Some(issue) = docker::inventory_row(
                row,
                &mut candidates,
                &self.project,
                phase,
                self.edge.as_deref(),
            )? {
                gap(&mut self.incomplete, issue);
            }
        }
        Ok(candidates)
    }

    pub(super) async fn snapshot(&mut self, phase: &str) -> Value {
        let mut snapshot = json!({
            "containers": {}, "cpu_limit_vcpu": null, "memory_limit_bytes": null,
            "observed_start_unix_ns": unix_time(),
        });
        let gaps_before = self.gap_count();
        let Ok(candidates) = self.inventory(phase).await else {
            gap(
                &mut self.incomplete,
                format!("{phase}: Docker inventory could not be read."),
            );
            return snapshot;
        };
        let mut containers = Containers::new();
        for (member, matches) in &candidates {
            let [(id, name)] = matches.as_slice() else {
                gap(
                    &mut self.incomplete,
                    format!("{phase}: ambiguous Docker inventory for {member}."),
                );
                continue;
            };
            let record = engine::get(&self.client, &format!("/containers/{id}/json"))
                .await
                .and_then(|raw| {
                    docker::inspect_record(
                        &raw,
                        id,
                        name,
                        member,
                        &self.project,
                        self.edge.as_deref(),
                    )
                });
            match record {
                Ok(record) => {
                    containers.insert(member.clone(), record);
                }
                Err(_) => gap(
                    &mut self.incomplete,
                    format!("{phase}: incomplete Docker inspect evidence for {member}."),
                ),
            }
        }
        for member in docker::required_members(self.edge.as_deref()) {
            if !candidates.contains_key(&member) {
                gap(
                    &mut self.incomplete,
                    format!("{phase}: missing {member} from Docker inventory."),
                );
            }
        }
        if let Some(bank) = containers.get_mut(BANK) {
            let image = bank["image_id"].as_str().expect("validated image ID");
            let revision = docker::bank_image_revision(&self.client, image).await;
            bank["image_revision"] = json!(revision);
        }
        let classic = self.edge.is_some();
        let mut endpoints = Value::Null;
        let route = docker::oracle_route(
            &self.client,
            &self.project,
            &containers,
            classic,
            &mut endpoints,
        )
        .await;
        if classic {
            snapshot["classic_endpoints"] = endpoints;
            snapshot["driver_cgroup"] =
                cgroup::read(std::process::id().into(), None).unwrap_or_default();
            if self.architecture.as_deref() != Some("aarch64")
                || !cfg!(all(target_os = "linux", target_arch = "aarch64"))
            {
                gap(
                    &mut self.incomplete,
                    "Classic qualification requires an ARM64 Linux Docker host and native operator.",
                );
            }
        }
        snapshot["oracle_data_network_id"] = json!(route);
        snapshot["observed_end_unix_ns"] = json!(unix_time());
        self.check_snapshot(
            &containers,
            &mut snapshot,
            phase,
            self.gap_count() == gaps_before,
        );
        snapshot["containers"] = json!(containers);
        snapshot
    }

    fn gap_count(&self) -> usize {
        self.incomplete.len()
            + self
                .events
                .as_ref()
                .map_or(0, |shared| shared.lock().unwrap().incomplete.len())
    }

    fn check_snapshot(
        &mut self,
        containers: &Containers,
        snapshot: &mut Value,
        phase: &str,
        complete: bool,
    ) {
        let mut cpu = Some(CpuRatio::new(0, 1));
        let mut memory = 0i128;
        let (mut cpu_complete, mut memory_complete) = (complete, complete);
        let classic = self.edge.is_some();
        if classic {
            if let Some((driver_cpu, driver_memory)) = effective_limits(&snapshot["driver_cgroup"])
            {
                cpu = Some(driver_cpu);
                memory = i128::from(driver_memory);
            } else {
                gap(
                    &mut self.incomplete,
                    format!(
                        "{phase}: Classic native driver cgroup evidence is unavailable or has incorrect limits."
                    ),
                );
                (cpu_complete, memory_complete) = (false, false);
            }
        }
        for (member, container) in containers {
            if container["running"] != true {
                self.violations
                    .push(format!("{phase}: {member} is not running."));
            }
            if container["oom_killed"] == true {
                self.violations
                    .push(format!("{phase}: {member} has OOMKilled set."));
            }
            if let Some(health) = container["health"]
                .as_str()
                .filter(|health| !matches!(*health, "none" | "healthy"))
            {
                self.violations
                    .push(format!("{phase}: {member} health is {health}."));
            }
            if classic {
                if member.starts_with("saltation/") && container["ports_private"] != true {
                    self.violations.push(format!(
                        "{phase}: {member} does not have private network ports."
                    ));
                }
                match effective_limits(&container["effective_cgroup"]) {
                    Some((limit, bytes))
                        if container["cpu_limit_vcpu"]
                            .as_f64()
                            .is_some_and(|configured| {
                                (configured - limit.vcpu()).abs() < 0.000_001
                            })
                            && container["memory_limit_bytes"].as_u64() == Some(bytes) =>
                    {
                        cpu = cpu.and_then(|sum| sum.add(limit));
                        memory += i128::from(bytes);
                    }
                    _ => {
                        gap(
                            &mut self.incomplete,
                            format!(
                                "{phase}: {member} lacks matching configured and effective cgroup limits."
                            ),
                        );
                        (cpu_complete, memory_complete) = (false, false);
                    }
                }
                continue;
            }
            if !member.starts_with("saltation/") {
                continue;
            }
            if let Some(ratio) = container["cpu_limit_ratio"].as_array() {
                let ratio = CpuRatio::new(
                    ratio[0].as_i64().unwrap().into(),
                    ratio[1].as_i64().unwrap().into(),
                );
                cpu = cpu.and_then(|sum| sum.add(ratio));
            } else {
                self.violations
                    .push(format!("{phase}: {member} has no hard CPU limit."));
                cpu_complete = false;
            }
            let limit = container["memory_limit_bytes"].as_i64().unwrap_or_default();
            if limit <= 0 {
                self.violations
                    .push(format!("{phase}: {member} has no hard memory limit."));
                memory_complete = false;
            } else {
                memory += i128::from(limit);
            }
        }
        if let Some(cpu) = cpu {
            if cpu_complete {
                snapshot["cpu_limit_vcpu"] = json!(cpu.vcpu());
            }
            if classic && cpu.numerator * 100 > cgroup::CPU_BUDGET_HUNDREDTHS * cpu.denominator {
                self.violations.push(format!(
                    "{phase}: Classic CPU limits including the driver and edge exceed 3.90 vCPU."
                ));
            } else if !classic && cpu.exceeds(CPU_BUDGET) {
                self.violations.push(format!(
                    "{phase}: Saltation CPU limits total {} vCPU (> {CPU_BUDGET}).",
                    cpu.vcpu()
                ));
            }
        } else {
            gap(
                &mut self.incomplete,
                format!("{phase}: Docker CPU limits exceeded the supported numeric range."),
            );
        }
        if memory_complete {
            if let Ok(memory) = u64::try_from(memory) {
                snapshot["memory_limit_bytes"] = json!(memory);
            } else {
                gap(
                    &mut self.incomplete,
                    format!("{phase}: Docker memory limits exceeded the supported numeric range."),
                );
            }
        }
        if classic && memory > cgroup::MEMORY_BUDGET {
            self.violations.push(format!("{phase}: Classic memory limits including the driver and edge exceed the approved budget."));
        } else if !classic && memory > MEMORY_BUDGET {
            self.violations.push(format!(
                "{phase}: Saltation memory limits total {memory} bytes (> 14 GiB)."
            ));
        }
    }

    pub(super) fn compare(&mut self, after: &Value) -> BTreeMap<String, BTreeSet<String>> {
        if self.edge.is_some() && self.before["driver_cgroup"] != after["driver_cgroup"] {
            gap(
                &mut self.incomplete,
                "Classic driver cgroup identity or quotas changed during the run.",
            );
        }
        let mut ids: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let before = &self.before["containers"];
        let after = &after["containers"];
        let mut members = BTreeSet::new();
        for inventory in [before, after] {
            for (member, record) in inventory.as_object().into_iter().flatten() {
                members.insert(member);
                let id = record["id"].as_str().expect("validated Docker ID");
                ids.entry(id.to_owned()).or_default().insert(member.clone());
            }
        }
        for member in members {
            let first = &before[member];
            let last = &after[member];
            if first.is_null() || last.is_null() {
                gap(
                    &mut self.incomplete,
                    format!("{member} was not identified in both Docker snapshots."),
                );
                continue;
            }
            if first["id"] != last["id"] {
                self.violations
                    .push(format!("{member} was replaced during the run."));
                continue;
            }
            for field in ["name", "started_at", "restart_count", "health"] {
                if first[field] != last[field] {
                    self.violations
                        .push(format!("{member} changed {field} during the run."));
                }
            }
            if self.edge.is_some() {
                for field in ["effective_cgroup", "network_ipv4", "ports_private"] {
                    if first[field] != last[field] {
                        gap(
                            &mut self.incomplete,
                            format!("{member} changed {field} during the run."),
                        );
                    }
                }
            }
            if self.edge.is_some() || member.starts_with("saltation/") {
                for field in [
                    "cpu_limit_ratio",
                    "memory_limit_bytes",
                    "image_id",
                    "compose_config_hash",
                ] {
                    if first[field] != last[field] {
                        gap(
                            &mut self.incomplete,
                            format!("{member} changed {field} during the run."),
                        );
                    }
                }
            }
        }
        ids
    }
}

fn effective_limits(group: &Value) -> Option<(CpuRatio, u64)> {
    let ratio = group["cpu_limit_ratio"].as_array()?;
    let [quota, period] = ratio.as_slice() else {
        return None;
    };
    Some((
        CpuRatio::new(quota.as_u64()?.into(), period.as_u64()?.into()),
        group["memory_limit_bytes"].as_u64()?,
    ))
}

fn unix_time() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}
