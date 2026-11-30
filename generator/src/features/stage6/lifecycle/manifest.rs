use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use chrono::TimeDelta;
use mongodb::bson::{Document, from_document};
use serde::Serialize;
use serde_json::{Value, json};

use crate::shared::planning::{LOOKALIKE_KINDS, Schedule, planned_counts, steps};
use crate::shared::truth::Stage6Journal;

use super::timing::{conflict, iso};
use super::workload::Workload;

pub(super) type People = BTreeMap<String, Document>;

#[derive(Default, Serialize)]
struct Counts {
    planned: usize,
    attempted: usize,
    completed: usize,
    rejected: usize,
    unresolved: usize,
    carried_in: usize,
}

pub(super) fn scenario_kind(kind: &str) -> &str {
    if LOOKALIKE_KINDS.contains(&kind) {
        "lookalike"
    } else {
        kind
    }
}

pub(super) fn account<'a>(people: &'a People, actor: &str) -> Result<&'a str> {
    people
        .get(actor)
        .and_then(|row| row.get_str("account_no").ok())
        .ok_or_else(|| conflict("protected roster has no account for the scheduled actor").into())
}

pub(super) async fn scenario_outcomes(
    schedule: &Schedule,
    journal: &Stage6Journal,
    people: &People,
) -> Result<Value> {
    let (states, credits) = journal.scenario_outcomes().await?;
    let profiles: BTreeMap<_, _> = schedule
        .profiles
        .iter()
        .map(|(actor, profile)| (actor.as_str(), profile.as_str()))
        .collect();
    let mut result = BTreeMap::<&str, BTreeMap<&str, BTreeMap<&str, Counts>>>::new();
    for episode in &schedule.episodes {
        let roles: Vec<_> = if episode.kind == "BC" {
            episode
                .roles
                .iter()
                .map(|(role, actor)| {
                    if role == "mule" {
                        ("C", actor, account(people, actor).ok())
                    } else {
                        ("B", actor, Some(actor.as_str()))
                    }
                })
                .collect()
        } else {
            vec![(
                scenario_kind(&episode.kind),
                &episode.roles["actor"],
                Some(episode.id.as_str()),
            )]
        };
        for (kind, actor, identity) in roles {
            let counts = result
                .entry(&episode.window)
                .or_default()
                .entry(kind)
                .or_default()
                .entry(profiles[actor.as_str()])
                .or_default();
            counts.planned += 1;
            let mut observed = BTreeSet::new();
            for active in episode
                .roles
                .values()
                .filter(|active| episode.kind != "BC" || *active == actor)
            {
                if let Some(actor_states) = states.get(&(episode.id.clone(), Some(active.clone())))
                {
                    observed.extend(actor_states.iter().map(String::as_str));
                }
            }
            counts.attempted += usize::from(observed.iter().any(|state| *state != "prepared"));
            counts.completed += usize::from(identity.is_some_and(|id| {
                credits.contains(&(episode.window.clone(), kind.into(), id.into()))
            }));
            counts.rejected += usize::from(observed.contains("declined"));
            counts.unresolved += usize::from(
                observed
                    .iter()
                    .any(|state| !matches!(*state, "prepared" | "succeeded" | "declined")),
            );
            counts.carried_in += usize::from(episode.carry_in && observed.contains("succeeded"));
        }
    }
    Ok(serde_json::to_value(result)?)
}

pub(super) async fn summary(
    workload: &Workload<'_>,
    journal: &Stage6Journal,
    people: &People,
    status: &str,
    progress: &Value,
    totals: Value,
) -> Result<Value> {
    let schedule = &workload.schedule;
    let quotas = planned_counts(schedule, workload.run.live_at.is_some());
    let mut planned = BTreeMap::<&str, usize>::new();
    let mut carry_in = BTreeMap::new();
    for episode in &schedule.episodes {
        *planned.entry(episode.kind.as_str()).or_default() += 1;
        if episode.carry_in {
            let times: BTreeSet<_> = steps(episode)
                .into_iter()
                .filter(|step| step.op == "atm_deposit")
                .map(|step| iso(episode.start + TimeDelta::seconds(step.offset)))
                .collect();
            carry_in.insert(&episode.id, times);
        }
    }
    let mut summary = json!({
        "run_id": journal.run_id,
        "status": status,
        "planned_scenarios": planned,
        "scenario_quotas": quotas,
        "d_carry_in_schedule": carry_in,
        "operations_by_class_and_persona": from_document::<Value>(journal.operation_breakdown().await?)?,
        "scenarios_by_window_class_and_persona": scenario_outcomes(schedule, journal, people).await?,
        "progress": progress,
    });
    summary
        .as_object_mut()
        .expect("summary is an object")
        .extend(
            totals
                .as_object()
                .ok_or_else(|| conflict("stage 6 totals are malformed"))?
                .clone(),
        );
    Ok(summary)
}
