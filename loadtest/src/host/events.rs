use super::{
    docker::{self, HEALTH, ID, NAME, PROJECT, PROJECT_LABEL, SERVICE_LABEL},
    engine::{EventStream, REQUEST_TIMEOUT},
    gap,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::oneshot, time::timeout};

const LIFECYCLE: [&str; 11] = [
    "oom", "restart", "start", "die", "stop", "kill", "destroy", "create", "rename", "pause",
    "unpause",
];
const HISTORY_LIMIT: usize = 256;
const MAX_EVENTS: usize = 20_000;
pub(super) const FENCE_NS: i64 = 500_000_000;

type EventKey = (i64, [u64; 2]);
type Counts = BTreeMap<EventKey, u64>;
pub(super) type Shared = Arc<Mutex<Events>>;

pub(super) fn event_time(value: i64) -> String {
    format!(
        "{}.{:09}",
        value.div_euclid(1_000_000_000),
        value.rem_euclid(1_000_000_000)
    )
}

fn material_event(raw: &Value, stamp: i64) -> Result<Option<Value>> {
    let kind = raw["Type"].as_str().context("missing Docker event type")?;
    let action = raw["Action"].as_str();
    let actor = &raw["Actor"];
    if kind == "network"
        && matches!(
            action,
            Some("connect" | "disconnect" | "destroy" | "remove")
        )
    {
        let id = docker::matching(&actor["ID"], &ID).context("invalid network ID")?;
        return Ok(Some(
            json!({ "id": id, "time_ns": stamp, "action": format!("network {}", action.unwrap_or_default()) }),
        ));
    }
    if kind != "container" {
        return Ok(None);
    }
    let action = action.context("missing Docker container event action")?;
    if !LIFECYCLE.contains(&action) && action != "update" && !action.starts_with("health_status") {
        return Ok(None);
    }
    let attributes = &actor["Attributes"];
    ensure!(attributes.is_object());
    let id = docker::matching(&actor["ID"], &ID).context("invalid container ID")?;
    let action = if action.starts_with("health_status") {
        let status = action
            .split_once(": ")
            .map(|(_, status)| status)
            .filter(|status| HEALTH.contains(status))
            .unwrap_or("unknown");
        format!("health_status: {status}")
    } else {
        action.to_owned()
    };
    Ok(Some(json!({
        "id": id, "time_ns": stamp, "action": action,
        "name": docker::matching(&attributes["name"], &NAME),
        "project": docker::matching(&attributes[PROJECT_LABEL], &PROJECT),
        "service": docker::matching(&attributes[SERVICE_LABEL], &NAME),
    })))
}

pub(super) struct Events {
    pub(super) since: i64,
    pub(super) audited_until: i64,
    pub(super) checkpoints: u64,
    pub(super) watermark: Option<i64>,
    pub(super) incomplete: Vec<String>,
    witness: Option<EventKey>,
    fingerprint: [RandomState; 2],
    material_keys: HashSet<String>,
    material: Vec<Value>,
    live: Counts,
}

impl Events {
    pub(super) fn new(since: i64) -> Self {
        Self {
            since,
            audited_until: since,
            checkpoints: 0,
            watermark: None,
            incomplete: Vec::new(),
            witness: None,
            fingerprint: [RandomState::new(), RandomState::new()],
            material_keys: HashSet::new(),
            material: Vec::new(),
            live: BTreeMap::new(),
        }
    }

    fn record(&mut self, line: &[u8]) -> Result<EventKey> {
        let parsed: Result<_> = (|| {
            let mut raw: Value = serde_json::from_slice(line)?;
            let stamp = raw["timeNano"]
                .as_i64()
                .filter(|stamp| *stamp > 0)
                .context("invalid Docker event timestamp")?;
            let material = if stamp >= self.since {
                material_event(&raw, stamp)?
            } else {
                None
            };
            raw.sort_all_objects();
            let key = (
                stamp,
                self.fingerprint.each_ref().map(|hash| hash.hash_one(&raw)),
            );
            Ok((key, material))
        })();
        let Ok((key, material)) = parsed else {
            gap(
                &mut self.incomplete,
                "Malformed Docker event prevents complete lifecycle coverage.",
            );
            bail!("invalid Docker event");
        };
        if let Some(event) = material {
            let event_key = event.to_string();
            if self.material_keys.len() == MAX_EVENTS {
                if !self.material_keys.contains(&event_key) {
                    gap(
                        &mut self.incomplete,
                        "Docker lifecycle evidence exceeded the bounded event buffer.",
                    );
                }
            } else if self.material_keys.insert(event_key) {
                self.material.push(event);
            }
        }
        Ok(key)
    }

    fn record_live(&mut self, line: &[u8]) {
        let Ok(key) = self.record(line) else { return };
        let stamp = key.0;
        self.watermark = Some(stamp.max(self.watermark.unwrap_or(0)));
        if stamp >= self.audited_until && add_count(&mut self.live, key).is_err() {
            gap(
                &mut self.incomplete,
                "Docker live watermark exceeded the bounded reconciliation buffer.",
            );
        }
    }

    fn reconcile(&mut self, cutoff: i64, fenced: &Counts, replay: &Counts) {
        let previous = self.audited_until;
        for records in [fenced, replay] {
            let overlap = records
                .first_key_value()
                .is_some_and(|(key, _)| key.0 <= previous);
            let witness_lost = self
                .witness
                .is_some_and(|witness| !records.contains_key(&witness));
            if !overlap && (records.values().sum::<u64>() >= HISTORY_LIMIT as u64 || witness_lost) {
                gap(
                    &mut self.incomplete,
                    "Docker latest event history lost overlap with an audited checkpoint.",
                );
                return;
            }
        }
        let missing = |observed: &Counts| {
            observed.iter().any(|(key, count)| {
                (previous..=cutoff).contains(&key.0) && replay.get(key).unwrap_or(&0) < count
            })
        };
        if missing(fenced) {
            gap(
                &mut self.incomplete,
                "Docker latest event history did not complete its fenced replay overlap.",
            );
            return;
        }
        if missing(&self.live) {
            gap(
                &mut self.incomplete,
                "Docker latest event history disagreed with the continuous live watermark.",
            );
            return;
        }
        if let Some(witness) = replay.keys().rev().find(|key| key.0 <= cutoff) {
            self.witness = Some(*witness);
        }
        self.audited_until = cutoff;
        self.live.retain(|key, _| key.0 >= cutoff);
        self.checkpoints += 1;
    }

    pub(super) fn evidence(
        &mut self,
        (project, edge): (&str, Option<&str>),
        before: &Value,
        binding: &Value,
        ids: &BTreeMap<String, BTreeSet<String>>,
        violations: &mut Vec<String>,
        incomplete: &mut Vec<String>,
    ) -> Vec<Value> {
        let mut evidence = Vec::new();
        let bound_networks = binding["bank_network_ids"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        self.material.sort_by_key(|event| event["time_ns"].as_i64());
        for event in &self.material {
            let action = event["action"].as_str().unwrap_or_default();
            if action.starts_with("network ") {
                if bound_networks.contains(&event["id"]) {
                    evidence.push(event.clone());
                    gap(
                        incomplete,
                        "Docker network membership changed on an inspected bank network.",
                    );
                }
                continue;
            }
            let id = event["id"].as_str().unwrap_or_default();
            let name = event["name"].as_str();
            let mut matches = ids.get(id).cloned().unwrap_or_default();
            if let Some(member) =
                docker::membership(name, &event["project"], &event["service"], project, edge)
            {
                matches.insert(member);
            }
            let concerns_project = event["project"] == project
                || name.is_some_and(|name| {
                    name.strip_prefix(project)
                        .is_some_and(|rest| rest.starts_with('-'))
                });
            if matches.is_empty() && !concerns_project && name.is_some() && edge.is_none() {
                continue;
            }
            let mut identity =
                json!({ "id": id, "time_ns": event["time_ns"], "action": action, "name": name });
            if matches.len() != 1 {
                gap(
                    incomplete,
                    "Docker event has unknown or ambiguous project membership.",
                );
                evidence.push(identity);
                continue;
            }
            let member = matches.first().expect("one member");
            identity["membership"] = json!(member);
            evidence.push(identity);
            if LIFECYCLE.contains(&action) {
                violations.push(format!("{member} emitted Docker {action} during the run."));
            } else if action == "update" && (edge.is_some() || member.starts_with("saltation/")) {
                gap(
                    incomplete,
                    format!("{member} had a Docker update; continuous quotas could not be proven."),
                );
            } else if let Some(status) = action.strip_prefix("health_status: ") {
                if status == "unknown" {
                    gap(
                        incomplete,
                        format!("{member} emitted an unrecognized Docker health event."),
                    );
                } else if before["containers"][member]["health"] != status
                    || matches!(status, "unhealthy" | "starting")
                {
                    violations.push(format!("{member} emitted Docker {action} during the run."));
                }
            }
        }
        evidence
    }
}

fn add_count(counts: &mut Counts, key: EventKey) -> Result<()> {
    ensure!(counts.len() < MAX_EVENTS || counts.contains_key(&key));
    *counts.entry(key).or_default() += 1;
    Ok(())
}

pub(super) async fn collect_live(
    client: Client,
    shared: Shared,
    since: i64,
    ready: oneshot::Sender<()>,
) {
    let opened = EventStream::open(&client, &format!("since={}", event_time(since))).await;
    let outcome = match opened {
        Ok(mut stream) => {
            let _ = ready.send(());
            loop {
                match stream.next().await {
                    Ok(Some(line)) => shared.lock().unwrap().record_live(&line),
                    Ok(None) => {
                        break "Docker live event stream ended before verification stopped it.";
                    }
                    Err(_) => {
                        break "Docker live event stream failed before verification stopped it.";
                    }
                }
            }
        }
        Err(_) => {
            gap(
                &mut shared.lock().unwrap().incomplete,
                "Docker live event stream failed before verification stopped it.",
            );
            let _ = ready.send(());
            return;
        }
    };
    gap(&mut shared.lock().unwrap().incomplete, outcome);
}

pub(super) async fn fenced(client: &Client, shared: &Shared, deadline: i64) -> Result<Counts> {
    timeout(REQUEST_TIMEOUT, async {
        let mut stream =
            EventStream::open(client, &format!("since=1&until={}", event_time(deadline))).await?;
        let mut counts = BTreeMap::new();
        while let Some(line) = stream.next().await? {
            let key = shared.lock().unwrap().record(&line)?;
            add_count(&mut counts, key)?;
        }
        Ok(counts)
    })
    .await?
}

pub(super) async fn reconcile(
    client: &Client,
    shared: &Shared,
    cutoff: i64,
    fenced: &Counts,
    drain: Duration,
) -> Result<()> {
    let mut stream = EventStream::open(client, "since=1").await?;
    let mut replay = BTreeMap::new();
    if let Ok(result) = timeout(drain, async {
        while let Some(line) = stream.next().await? {
            let key = shared.lock().unwrap().record(&line)?;
            add_count(&mut replay, key)?;
        }
        bail!("unbounded Docker replay ended early");
    })
    .await
    {
        return result;
    }
    shared.lock().unwrap().reconcile(cutoff, fenced, &replay);
    Ok(())
}
