use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, anyhow, ensure};
use chrono::{Days, FixedOffset, NaiveDate, TimeDelta, TimeZone, Timelike};
use serde::{Deserialize, Serialize};

use super::{Instant, PRIOR_DAY, steps};
use crate::shared::random::PythonRandom;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ScheduleConfig {
    pub population: usize,
    pub amplification: usize,
    pub annual: Option<BTreeMap<String, usize>>,
    pub live: Option<BTreeMap<String, usize>>,
    pub normal: bool,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            population: 20_000,
            amplification: 20,
            annual: None,
            live: None,
            normal: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Episode {
    pub id: String,
    pub kind: String,
    #[serde(serialize_with = "super::serialize_instant")]
    pub start: Instant,
    pub roles: BTreeMap<String, String>,
    pub window: String,
    pub carry_in: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Schedule {
    pub episodes: Vec<Episode>,
    pub dormant: BTreeSet<String>,
    pub profiles: Vec<(String, String)>,
    pub reserved: BTreeSet<String>,
    pub blocked_days: BTreeMap<chrono::NaiveDate, BTreeSet<String>>,
}

pub const LOOKALIKE_KINDS: [&str; 6] = [
    "travel",
    "trip",
    "online",
    "new_phone",
    "purchase",
    "household",
];
const QUOTA_KEYS: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "lookalike"];
pub const KST: FixedOffset = FixedOffset::east_opt(9 * 3600).unwrap();
pub const DEFAULT_MAINTENANCE_MINUTES: u32 = 30;

pub fn instant(day: NaiveDate, hour: u32, minute: u32, second: u32) -> Instant {
    KST.from_local_datetime(
        &day.and_hms_opt(hour, minute, second)
            .expect("valid KST time"),
    )
    .single()
    .expect("fixed offset KST time")
}

pub fn world_customer_numbers(population: usize, start: usize) -> Result<Vec<String>> {
    let end = start
        .checked_add(population)
        .filter(|end| *end <= 100_000_000)
        .ok_or_else(|| anyhow!("Stage 6 customer slots must fit in eight digits"))?;
    Ok((start..end).map(|index| format!("C{index:08}")).collect())
}

pub fn maintenance_minutes() -> Result<u32> {
    match std::env::var("SALTATION_MAINTENANCE_MINUTES") {
        Ok(value) => parse_maintenance_minutes(&value),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_MAINTENANCE_MINUTES),
        Err(error) => Err(error.into()),
    }
}

pub fn parse_maintenance_minutes(raw: &str) -> Result<u32> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(DEFAULT_MAINTENANCE_MINUTES);
    }
    let parsed = raw.parse::<i64>()?;
    ensure!(
        (0..=60).contains(&parsed),
        "SALTATION_MAINTENANCE_MINUTES must be in 0..=60, got {parsed}"
    );
    Ok(parsed as u32)
}

pub fn in_maintenance_window(at: Instant, minutes: u32) -> bool {
    let at = at.with_timezone(&KST);
    at.hour() == 0 && at.minute() < minutes
}

fn extra_role(kind: &str) -> Option<&'static str> {
    match kind {
        "A" | "E" | "purchase" => Some("receiver"),
        "D" | "household" => Some("second"),
        _ => None,
    }
}

fn quotas(
    overrides: Option<&BTreeMap<String, usize>>,
    defaults: [usize; 8],
    multiplier: usize,
    roster_len: usize,
) -> Result<BTreeMap<&'static str, usize>> {
    if let Some(overrides) = overrides {
        ensure!(
            overrides
                .keys()
                .all(|kind| QUOTA_KEYS.contains(&kind.as_str())),
            "scenario quotas must be nonnegative integers keyed by A–G or lookalike"
        );
    }
    QUOTA_KEYS.into_iter().zip(defaults).map(|(kind, count)| {
        let count = match overrides {
            Some(overrides) => overrides.get(kind).copied().unwrap_or(0),
            None => count.checked_mul(multiplier).ok_or_else(|| anyhow!("scenario quota overflow"))?,
        };
        ensure!(count <= roster_len, "unschedulable {kind} quota: need at least {count} distinct customers, have {roster_len}");
        Ok((kind, count))
    }).collect()
}

fn required_subjects(quotas: &BTreeMap<&str, usize>) -> usize {
    let lookalikes = quotas["lookalike"];
    let paired = 2 * (lookalikes / LOOKALIKE_KINDS.len())
        + LOOKALIKE_KINDS[..lookalikes % LOOKALIKE_KINDS.len()]
            .iter()
            .filter(|kind| extra_role(kind).is_some())
            .count();
    quotas.values().sum::<usize>() + quotas["A"] + quotas["D"] + quotas["E"] + paired
}

struct ScheduleBuilder {
    schedule: Schedule,
    rng: PythonRandom,
    first: NaiveDate,
    latest_annual: NaiveDate,
    live_phase: Option<Instant>,
    maintenance: Option<u32>,
}

impl ScheduleBuilder {
    fn add(&mut self, kind: &str, roles: BTreeMap<String, String>, window: &str) -> Result<()> {
        let carry_in = kind == "D" && window == "live";
        let start = if let Some(phase) = self.live_phase.filter(|_| window == "live") {
            match kind {
                "D" => phase - TimeDelta::days(2),
                "F" => {
                    let start = instant(phase.date_naive(), 3, 0, 0);
                    if start < phase {
                        start + TimeDelta::days(1)
                    } else {
                        start
                    }
                }
                _ => phase,
            }
        } else {
            let span = (self.latest_annual - self.first).num_days();
            let earliest = if kind == "D" {
                2
            } else {
                i64::from(PRIOR_DAY.contains(&kind))
            };
            ensure!(
                earliest <= span,
                "unschedulable {kind}: not enough dates for the setup and episode"
            );
            let offset = earliest + self.rng.randbelow((span - earliest + 1) as usize) as i64;
            let day = self.first + TimeDelta::days(offset - if kind == "D" { 2 } else { 0 });
            instant(day, if kind == "F" { 3 } else { 10 }, 0, 0)
        };
        let mut episode = Episode {
            id: format!("{window}-{kind}-{}", self.schedule.episodes.len()),
            kind: kind.into(),
            start,
            roles,
            window: window.into(),
            carry_in,
        };
        let actions = steps(&episode);
        if window == "live" {
            let maintenance = match self.maintenance {
                Some(minutes) => minutes,
                None => maintenance_minutes()?,
            };
            self.maintenance = Some(maintenance);
            for _ in 0..4 {
                let Some(earliest) = actions
                    .iter()
                    .filter(|action| !matches!(action.op.as_str(), "sms" | "term_identity"))
                    .map(|action| episode.start + TimeDelta::seconds(action.offset))
                    .find(|at| in_maintenance_window(*at, maintenance))
                else {
                    break;
                };
                ensure!(maintenance < 60, "minute must be in 0..59");
                let end = instant(earliest.date_naive(), 0, maintenance, 0);
                episode.start += end - earliest + TimeDelta::seconds(1);
            }
        }
        let begins = (episode.start + TimeDelta::seconds(actions[0].offset)).date_naive();
        let ends =
            (episode.start + TimeDelta::seconds(actions[actions.len() - 1].offset)).date_naive();
        ensure!(
            begins >= self.first,
            "unschedulable {kind}: setup predates backfill"
        );
        for offset in 0..=(ends - begins).num_days() {
            self.schedule
                .blocked_days
                .entry(begins + TimeDelta::days(offset))
                .or_default()
                .extend(episode.roles.values().cloned());
        }
        self.schedule
            .reserved
            .extend(episode.roles.values().cloned());
        self.schedule.episodes.push(episode);
        Ok(())
    }
}

pub fn build_schedule(
    config: &ScheduleConfig,
    seed: impl Into<i128>,
    first: NaiveDate,
    days: usize,
    live_start: Option<Instant>,
    customers: &[String],
) -> Result<Schedule> {
    build_schedule_inner(
        config,
        seed.into(),
        first,
        days,
        live_start,
        customers,
        None,
    )
}

pub fn build_schedule_with_maintenance(
    config: &ScheduleConfig,
    seed: impl Into<i128>,
    first: NaiveDate,
    days: usize,
    live_start: Option<Instant>,
    customers: &[String],
    maintenance: u32,
) -> Result<Schedule> {
    ensure!(maintenance <= 60, "maintenance minutes must be in 0..=60");
    build_schedule_inner(
        config,
        seed.into(),
        first,
        days,
        live_start,
        customers,
        Some(maintenance),
    )
}

fn build_schedule_inner(
    config: &ScheduleConfig,
    seed: i128,
    first: NaiveDate,
    days: usize,
    live_start: Option<Instant>,
    customers: &[String],
    maintenance: Option<u32>,
) -> Result<Schedule> {
    ensure!(
        config.amplification > 0,
        "amplification must be a positive integer"
    );
    let mut roster = customers.to_vec();
    roster.sort();
    ensure!(
        roster.windows(2).all(|pair| pair[0] != pair[1]),
        "customer roster contains duplicate subjects"
    );
    let annual = quotas(
        config.annual.as_ref(),
        [10, 10, 5, 5, 15, 15, 10, 100],
        config.amplification,
        roster.len(),
    )?;
    let live = quotas(
        config.live.as_ref(),
        [2, 2, 2, 2, 2, 2, 2, 7],
        1,
        if live_start.is_some() {
            roster.len()
        } else {
            usize::MAX
        },
    )?;
    let live = if live_start.is_none() {
        QUOTA_KEYS.into_iter().map(|kind| (kind, 0)).collect()
    } else {
        live
    };
    for (window, quotas) in [("annual", &annual), ("live", &live)] {
        ensure!(
            quotas["C"] <= quotas["B"] && quotas["B"] <= 2 * quotas["C"],
            "unschedulable {window} B/C quotas: require C <= B <= 2*C"
        );
    }

    let end = first
        .checked_add_days(Days::new(days as u64))
        .ok_or_else(|| anyhow!("schedule end date is out of range"))?;
    let mut latest_annual = end
        .pred_opt()
        .ok_or_else(|| anyhow!("annual end date is out of range"))?;
    let live_phase = if let Some(cutover) = live_start.map(|at| at.with_timezone(&KST)) {
        ensure!(
            (first..=end).contains(&cutover.date_naive()),
            "unschedulable live cutover outside the schedule date range"
        );
        let phase = cutover + TimeDelta::seconds(1);
        if live["D"] > 0 {
            ensure!(
                (phase + TimeDelta::seconds(30)).date_naive() == cutover.date_naive(),
                "unschedulable live D near KST midnight"
            );
            ensure!(
                (phase - TimeDelta::days(2)).date_naive() >= first,
                "unschedulable live D: two preparation dates are required before cutover"
            );
        }
        latest_annual = latest_annual.min((cutover - TimeDelta::minutes(665)).date_naive());
        Some(phase)
    } else {
        None
    };
    ensure!(
        latest_annual >= first || annual.values().all(|count| *count == 0),
        "unschedulable annual episodes: no eligible business date"
    );
    ensure!(
        annual["D"] == 0 || (latest_annual - first).num_days() >= 2,
        "unschedulable annual D: three business dates are required"
    );
    let needed = required_subjects(&annual) + required_subjects(&live);
    ensure!(
        needed <= roster.len(),
        "unschedulable quotas: need {needed} distinct customers, have {}",
        roster.len()
    );

    let mut rng = PythonRandom::seeded_int(seed);
    rng.shuffle(&mut roster);
    let profiles = roster
        .iter()
        .enumerate()
        .map(|(index, customer)| {
            (
                customer.clone(),
                super::profiles::PROFILES[index % 4].name.to_owned(),
            )
        })
        .collect();
    let victim_count = annual["B"] + live["B"];
    let victims: Vec<_> = roster
        .iter()
        .skip(3)
        .step_by(4)
        .take(victim_count)
        .cloned()
        .collect();
    ensure!(
        victims.len() == victim_count,
        "unschedulable B quota: insufficient distinct older customers"
    );
    let victim_set: BTreeSet<_> = victims.iter().cloned().collect();
    let mut victim_pool = victims.into_iter();
    let mut pool = roster
        .into_iter()
        .filter(|customer| !victim_set.contains(customer));
    let mut builder = ScheduleBuilder {
        schedule: Schedule {
            profiles,
            ..Schedule::default()
        },
        rng,
        first,
        latest_annual,
        live_phase,
        maintenance,
    };
    for (window, quotas) in [("annual", annual), ("live", live)] {
        for index in 0..quotas["C"] {
            let mule = pool.next().expect("validated quota");
            builder.schedule.dormant.insert(mule.clone());
            let mut roles = BTreeMap::from([
                (
                    "victim_1".into(),
                    victim_pool.next().expect("validated victim quota"),
                ),
                ("mule".into(), mule),
            ]);
            if index < quotas["B"] - quotas["C"] {
                roles.insert(
                    "victim_2".into(),
                    victim_pool.next().expect("validated victim quota"),
                );
            }
            builder.add("BC", roles, window)?;
        }
        let kinds = ["A", "D", "E", "F", "G"]
            .into_iter()
            .flat_map(|kind| std::iter::repeat_n(kind, quotas[kind]))
            .chain(
                LOOKALIKE_KINDS
                    .into_iter()
                    .cycle()
                    .take(quotas["lookalike"]),
            );
        for kind in kinds {
            let mut roles =
                BTreeMap::from([("actor".into(), pool.next().expect("validated quota"))]);
            if let Some(role) = extra_role(kind) {
                roles.insert(role.into(), pool.next().expect("validated quota"));
            }
            builder.add(kind, roles, window)?;
        }
    }
    sort_episodes(&mut builder.schedule.episodes);
    Ok(builder.schedule)
}

pub(super) fn sort_episodes(episodes: &mut [Episode]) {
    episodes.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
}

pub fn planned_counts(
    schedule: &Schedule,
    live: bool,
) -> BTreeMap<String, BTreeMap<String, usize>> {
    let mut windows = BTreeMap::<String, BTreeMap<String, usize>>::new();
    for episode in &schedule.episodes {
        if episode.window == "live" && !live {
            continue;
        }
        let counts = windows.entry(episode.window.clone()).or_default();
        if episode.kind == "BC" {
            *counts.entry("B".into()).or_default() += episode
                .roles
                .keys()
                .filter(|role| role.starts_with("victim"))
                .count();
            *counts.entry("C".into()).or_default() += 1;
        } else {
            let kind = if LOOKALIKE_KINDS.contains(&episode.kind.as_str()) {
                "lookalike"
            } else {
                &episode.kind
            };
            *counts.entry(kind.into()).or_default() += 1;
        }
    }
    windows
}
