use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use anyhow::{Result, ensure};
use chrono::{NaiveDate, SecondsFormat, TimeDelta};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    Episode, Instant, KST, Schedule, ScheduleConfig, Step, build_schedule, instant,
    normal_episodes, profile, profile_amount, steps, world_customer_numbers,
};

pub const WORKLOAD_VERSION: u8 = 3;
pub const DEFAULT_TERMINAL: &str = "ATM-11-001";

pub fn isoformat(at: &Instant) -> String {
    let format = if at.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    at.to_rfc3339_opts(format, false)
}

pub(super) fn serialize_instant<S: Serializer>(
    at: &Instant,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&isoformat(at))
}

pub fn python_json(value: &Value, spaced: bool) -> String {
    fn write_value(value: &Value, spaced: bool, out: &mut String) {
        let delimiter = if spaced { ", " } else { "," };
        match value {
            Value::Object(object) => {
                out.push('{');
                let entries: BTreeMap<_, _> = object.iter().collect();
                for (index, (key, value)) in entries.into_iter().enumerate() {
                    if index > 0 {
                        out.push_str(delimiter);
                    }
                    write_value(&json!(key), spaced, out);
                    out.push_str(if spaced { ": " } else { ":" });
                    write_value(value, spaced, out);
                }
                out.push('}');
            }
            Value::Array(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        out.push_str(delimiter);
                    }
                    write_value(value, spaced, out);
                }
                out.push(']');
            }
            Value::String(string) => {
                let encoded = serde_json::to_string(string).expect("JSON string");
                for character in encoded.chars() {
                    if ('\u{20}'..='\u{7e}').contains(&character) {
                        out.push(character);
                    } else {
                        let mut units = [0_u16; 2];
                        for unit in character.encode_utf16(&mut units) {
                            write!(out, "\\u{unit:04x}").expect("writing to String");
                        }
                    }
                }
            }
            _ => out.push_str(&value.to_string()),
        }
    }
    let mut out = String::new();
    write_value(value, spaced, &mut out);
    out
}

pub fn raw_digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(python_json(value, false)))
}

pub fn digest(value: &Value) -> String {
    format!("sha256:{}", raw_digest(value))
}

pub fn fixture_roster_digest(mapping: &Value) -> String {
    format!("{:x}", Sha256::digest(python_json(mapping, true)))
}

pub fn episodes_digest(episodes: &[Episode]) -> String {
    digest(&json!(episodes))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Due {
    pub at: Instant,
    pub episode: Episode,
    pub step: Step,
    pub final_step: bool,
}

impl Due {
    pub fn is_normal(&self) -> bool {
        self.episode.kind.starts_with("normal_")
    }

    fn new(episode: &Episode, step: Step, final_step: bool) -> Self {
        Self {
            at: episode.start + TimeDelta::seconds(step.offset),
            episode: episode.clone(),
            step,
            final_step,
        }
    }
}

pub fn index_scenarios(schedule: &Schedule) -> BTreeMap<NaiveDate, Vec<Episode>> {
    let mut days = BTreeMap::<_, Vec<_>>::new();
    for episode in &schedule.episodes {
        let dates: BTreeSet<_> = steps(episode)
            .into_iter()
            .map(|step| (episode.start + TimeDelta::seconds(step.offset)).date_naive())
            .collect();
        for day in dates {
            days.entry(day).or_default().push(episode.clone());
        }
    }
    days
}

pub fn scenario_work(day: NaiveDate, episodes: &[Episode]) -> Vec<Due> {
    let mut due = Vec::new();
    for episode in episodes {
        let actions = steps(episode);
        let len = actions.len();
        for (index, step) in actions.into_iter().enumerate() {
            if (episode.start + TimeDelta::seconds(step.offset)).date_naive() == day {
                due.push(Due::new(episode, step, index + 1 == len));
            }
        }
    }
    due
}

pub fn work_for_day(
    schedule: &Schedule,
    config: &ScheduleConfig,
    run: &RunConfig,
    seed: impl Into<i128>,
    day: NaiveDate,
    scenarios: &[Episode],
    live: bool,
) -> Vec<Due> {
    let seed = seed.into();
    let mut due = scenario_work(day, scenarios);
    if live {
        due.retain(|item| item.episode.window == "live");
    }
    if !config.normal {
        due.sort_by(|a, b| {
            a.at.cmp(&b.at)
                .then_with(|| a.episode.id.cmp(&b.episode.id))
        });
        return due;
    }
    let profiles: BTreeMap<_, _> = schedule
        .profiles
        .iter()
        .map(|(customer, name)| (customer, profile(name)))
        .collect();
    for mut episode in normal_episodes(schedule, config, seed, day, run.first) {
        let actions = steps(&episode);
        let last = actions.last().expect("normal activity has steps");
        if run.live_at.is_some_and(|at| {
            episode.start < at && at <= episode.start + TimeDelta::seconds(last.offset)
        }) {
            continue;
        }
        if live {
            episode.window = "live".into();
            episode.id = format!("live:{}", episode.id);
        }
        let actor = &episode.roles["actor"];
        let profile = profiles[actor];
        let (device, region) = profile.context(seed, actor, &episode.id);
        let len = actions.len();
        for (index, mut step) in actions.into_iter().enumerate() {
            if !matches!(step.op.as_str(), "card" | "inbound") {
                step.context.insert("device".into(), device.clone());
                if !step.op.starts_with("atm_") {
                    step.context.insert("region".into(), region.into());
                }
            }
            if episode.kind == "normal_atm" && step.op.starts_with("atm_") {
                let region_number = region.strip_prefix("KR-").expect("domestic ATM region");
                step.args.insert(
                    "terminal_id".into(),
                    json!(format!("ATM-{region_number}-001")),
                );
            }
            if step.args.contains_key("amount") {
                step.args.insert(
                    "amount".into(),
                    json!(profile_amount(profile, &episode, seed)),
                );
            }
            due.push(Due::new(&episode, step, index + 1 == len));
        }
    }
    due.sort_by(|a, b| {
        a.at.cmp(&b.at)
            .then_with(|| a.episode.id.cmp(&b.episode.id))
    });
    due
}

pub fn build_day_waves_digest(waves: &[Vec<Due>]) -> String {
    day_waves_digest(waves.iter().map(Vec::as_slice))
}

fn day_waves_digest<'a>(waves: impl Iterator<Item = &'a [Due]>) -> String {
    let values: Vec<_> = waves
        .map(|wave| {
            wave.iter()
                .map(|item| {
                    let step = &item.step;
                    json!([
                        item.episode.id,
                        step.name,
                        isoformat(&item.at),
                        step.op,
                        step.actor,
                        step.peer,
                        step.args
                    ])
                })
                .collect::<Vec<_>>()
        })
        .collect();
    digest(&json!(values))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wave {
    pub index: usize,
    pub at: Instant,
    pub items: Vec<Due>,
}

fn waves(items: &[Due], workers: usize) -> impl Iterator<Item = &[Due]> {
    let mut offset = 0;
    std::iter::from_fn(move || {
        if offset == items.len() {
            return None;
        }
        let start = offset;
        let mut subjects = BTreeSet::new();
        for item in items[start..].iter().take(workers.max(1)) {
            let involved = std::iter::once(item.step.actor.as_str())
                .chain(item.step.peer.as_deref())
                .map(|subject| (false, subject))
                .chain(item.step.op.starts_with("atm_").then(|| {
                    (
                        true,
                        item.step
                            .args
                            .get("terminal_id")
                            .and_then(Value::as_str)
                            .unwrap_or(DEFAULT_TERMINAL),
                    )
                }));
            if involved.clone().any(|subject| subjects.contains(&subject)) {
                break;
            }
            subjects.extend(involved);
            offset += 1;
        }
        Some(&items[start..offset])
    })
}

pub fn day_buckets(items: &[Due], workers: usize, bucket_seconds: i64) -> Vec<Vec<Wave>> {
    assert!(bucket_seconds > 0, "positive bucket size");
    let mut index = 0;
    items
        .chunk_by(|a, b| {
            a.at.timestamp().div_euclid(bucket_seconds)
                == b.at.timestamp().div_euclid(bucket_seconds)
        })
        .map(|bucket| {
            bucket
                .chunk_by(|a, b| a.at == b.at)
                .flat_map(|same_time| waves(same_time, workers))
                .map(|items| {
                    index += 1;
                    Wave {
                        index,
                        at: items[0].at,
                        items: items.to_vec(),
                    }
                })
                .collect()
        })
        .collect()
}

pub fn checkpoint_digest(buckets: &[Vec<Wave>]) -> String {
    day_waves_digest(buckets.iter().flatten().map(|wave| wave.items.as_slice()))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WindowCounts {
    pub episodes: BTreeMap<String, usize>,
    pub operations: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScheduleIdentity {
    pub workload_version: u8,
    pub schedule_digest: String,
    pub backfill_schedule_digest: String,
    pub planned_counts: BTreeMap<String, WindowCounts>,
}

pub fn build_schedule_identity(schedule: &Schedule, backfill_end: Instant) -> ScheduleIdentity {
    let mut items = Vec::new();
    let mut planned_counts = BTreeMap::from([
        (
            "backfill".to_owned(),
            WindowCounts {
                episodes: BTreeMap::new(),
                operations: 0,
            },
        ),
        (
            "live".to_owned(),
            WindowCounts {
                episodes: BTreeMap::new(),
                operations: 0,
            },
        ),
    ]);
    for episode in &schedule.episodes {
        let window = if episode.window == "live" {
            "live"
        } else {
            "backfill"
        };
        let actions = steps(episode);
        let counts = planned_counts.get_mut(window).expect("known window");
        *counts.episodes.entry(episode.kind.clone()).or_default() += 1;
        counts.operations += actions.len();
        for (step_order, step) in actions.into_iter().enumerate() {
            let at = episode.start + TimeDelta::seconds(step.offset);
            items.push((at, episode, step, step_order));
        }
    }
    items.sort_by(
        |(at, ep, step, order), (next_at, next_ep, next_step, next_order)| {
            (at, &ep.id, &step.name, order).cmp(&(
                next_at,
                &next_ep.id,
                &next_step.name,
                next_order,
            ))
        },
    );
    let mut all = Vec::new();
    for (at, episode, step, order) in &items {
        let expected_declined = step
            .args
            .get("expect_declined")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut step_value = serde_json::to_value(step).expect("serializable step");
        step_value["expect_declined"] = json!(expected_declined);
        step_value["region"] = json!(step.context.get("region"));
        step_value["device"] = json!(step.context.get("device"));
        step_value["foreign_ip"] = json!(step.context.get("ip"));
        all.push(json!({
            "at": isoformat(at),
            "episode": episode,
            "step": step_value,
            "step_order": order,
        }));
    }
    let payload = |items: &[Value]| json!({"dormant": schedule.dormant, "profiles": schedule.profiles, "items": items});
    let cutoff = items.partition_point(|(at, _, _, _)| *at < backfill_end);
    ScheduleIdentity {
        workload_version: WORKLOAD_VERSION,
        schedule_digest: digest(&payload(&all)),
        backfill_schedule_digest: digest(&payload(&all[..cutoff])),
        planned_counts,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunConfig {
    pub first: NaiveDate,
    pub days: usize,
    #[serde(serialize_with = "serialize_optional_instant")]
    pub live_at: Option<Instant>,
    pub live_seconds: i64,
    pub workers: usize,
    pub bucket_seconds: i64,
    pub start: usize,
}

fn serialize_optional_instant<S: Serializer>(
    at: &Option<Instant>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    at.map(|at| isoformat(&at.with_timezone(&KST)))
        .serialize(serializer)
}

impl RunConfig {
    pub fn new(first: NaiveDate) -> Self {
        Self {
            first,
            days: 365,
            live_at: None,
            live_seconds: 86_400,
            workers: 8,
            bucket_seconds: 60,
            start: 0,
        }
    }

    pub fn backfill_end(&self) -> Instant {
        let end = instant(self.first, 0, 0, 0) + TimeDelta::days(self.days as i64);
        self.live_at
            .map_or(end, |at| end.min(at.with_timezone(&KST)))
    }
}

pub fn validate_timing(schedule: &Schedule, run: &RunConfig) -> Result<()> {
    ensure!(
        run.workers > 0 && run.bucket_seconds > 0 && run.live_seconds > 0 && run.days > 0,
        "days, workers, bucket size and live duration must be positive"
    );
    ensure!(
        run.workers <= 64 && run.bucket_seconds <= 3600,
        "at most 64 workers and 3600 seconds per bucket are supported"
    );
    let first = instant(run.first, 0, 0, 0);
    let backfill_end = run.backfill_end();
    for episode in &schedule.episodes {
        for step in steps(episode) {
            let at = episode.start + TimeDelta::seconds(step.offset);
            let backfill = first <= at
                && at < backfill_end
                && (episode.window == "annual" || episode.carry_in || step.offset < 0);
            let live = episode.window == "live"
                && run.live_at.is_some_and(|start| {
                    start <= at && at < start + TimeDelta::seconds(run.live_seconds)
                });
            ensure!(
                backfill || live,
                "scenario {}/{} falls outside its executable phase",
                episode.kind,
                step.name
            );
        }
    }
    Ok(())
}

pub fn stage6_inputs(
    config: &ScheduleConfig,
    run: &RunConfig,
    seed: impl Into<i128>,
    schedule: &Schedule,
    numbers: &[String],
) -> Value {
    let start = instant(run.first, 0, 0, 0);
    let end = run.backfill_end();
    let preparation = start - TimeDelta::days(if schedule.dormant.is_empty() { 0 } else { 366 });
    let mut inputs = json!({
        "version": 2,
        "seed": seed.into(),
        "config": config,
        "run": run,
        "roster_slots": raw_digest(&json!(numbers)),
        "preparation_start": isoformat(&preparation),
        "backfill_start": isoformat(&start),
        "backfill_end": isoformat(&end),
    });
    let identity = serde_json::to_value(build_schedule_identity(schedule, end))
        .expect("serializable identity");
    inputs
        .as_object_mut()
        .expect("inputs object")
        .extend(identity.as_object().expect("identity object").clone());
    inputs
}

pub fn plan_stage6(
    config: &ScheduleConfig,
    run: &RunConfig,
    seed: impl Into<i128>,
) -> Result<(Vec<String>, Schedule, Value)> {
    let seed = seed.into();
    let numbers = world_customer_numbers(config.population, run.start)?;
    let schedule = build_schedule(config, seed, run.first, run.days, run.live_at, &numbers)?;
    validate_timing(&schedule, run)?;
    let inputs = stage6_inputs(config, run, seed, &schedule, &numbers);
    Ok((numbers, schedule, inputs))
}
