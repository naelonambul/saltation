use std::fmt::Write;

use blake2::{
    Blake2bVar,
    digest::{Update, VariableOutput},
};
use chrono::{Datelike, NaiveDate, TimeDelta};

use super::{Episode, Schedule, ScheduleConfig, instant, sort_episodes};
use crate::shared::random::PythonRandom;

pub const NORMAL_CARD_ANNUAL_CAP: usize = 100;
pub const REGIONS: [&str; 8] = [
    "KR-11", "KR-26", "KR-27", "KR-28", "KR-29", "KR-30", "KR-31", "KR-41",
];
pub const NORMAL_SCHEDULE_KINDS: [&str; 5] = [
    "normal_transfer",
    "normal_income",
    "normal_card",
    "normal_atm",
    "normal_login_balance",
];
const BANKING_KRW_ANCHORS: [(f64, f64); 5] = [
    (0., 1_000.),
    (50., 30_000.),
    (90., 300_000.),
    (99., 1_000_000.),
    (100., 2_000_000.),
];
const CARD_KRW_ANCHORS: [(f64, f64); 5] = [
    (0., 1_000.),
    (50., 9_000.),
    (90., 49_000.),
    (99., 113_000.),
    (100., 250_000.),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cadence {
    pub annual: i64,
    pub hour: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: &'static str,
    pub cadences: [Cadence; 5],
    pub income_activity: &'static str,
    pub income_krw: i64,
    pub cash_krw: i64,
    pub devices: &'static [&'static str],
    pub location_count: usize,
}

const fn cadence(annual: i64, hour: i64) -> Cadence {
    Cadence { annual, hour }
}

pub const PROFILES: [Profile; 4] = [
    Profile {
        name: "working",
        cadences: [
            cadence(60, 18),
            cadence(12, 8),
            cadence(96, 12),
            cadence(24, 17),
            cadence(55, 19),
        ],
        income_activity: "salary",
        income_krw: 3_100_000,
        cash_krw: 50_000,
        devices: &["phone", "laptop"],
        location_count: 2,
    },
    Profile {
        name: "student",
        cadences: [
            cadence(65, 20),
            cadence(12, 10),
            cadence(98, 14),
            cadence(12, 16),
            cadence(56, 21),
        ],
        income_activity: "settlement",
        income_krw: 450_000,
        cash_krw: 30_000,
        devices: &["phone", "tablet"],
        location_count: 2,
    },
    Profile {
        name: "sole_trader",
        cadences: [
            cadence(68, 15),
            cadence(52, 7),
            cadence(88, 13),
            cadence(32, 11),
            cadence(17, 17),
        ],
        income_activity: "settlement",
        income_krw: 850_000,
        cash_krw: 100_000,
        devices: &["phone", "terminal", "laptop"],
        location_count: 3,
    },
    Profile {
        name: "older",
        cadences: [
            cadence(50, 11),
            cadence(12, 9),
            cadence(60, 10),
            cadence(48, 14),
            cadence(66, 16),
        ],
        income_activity: "settlement",
        income_krw: 1_200_000,
        cash_krw: 80_000,
        devices: &["phone"],
        location_count: 1,
    },
];

pub fn profile(name: &str) -> &'static Profile {
    PROFILES
        .iter()
        .find(|profile| profile.name == name)
        .expect("known profile")
}

impl Profile {
    pub fn amount(self, kind: &str, rng: &mut PythonRandom) -> i64 {
        match kind {
            "normal_income" => self.income_krw,
            "normal_atm" => self.cash_krw,
            "normal_card" => sample_domestic_amount(rng),
            "normal_transfer" | "normal_visit" => quantile(rng, &BANKING_KRW_ANCHORS),
            _ => panic!("no amount for {kind}"),
        }
    }

    pub fn context(
        self,
        seed: impl Into<i128>,
        customer: &str,
        occurrence: &str,
    ) -> (String, &'static str) {
        let seed = seed.into();
        let home = (stable_number(seed, &[customer]) % REGIONS.len() as u64) as usize;
        let activity = stable_number(seed, &[occurrence]);
        let device_count = self.devices.len() as u64;
        let device = self.devices[(activity % device_count) as usize];
        let displacement = (activity / device_count % self.location_count as u64) as usize;
        let region = REGIONS[(home + displacement) % REGIONS.len()];
        (format!("dev-{customer}-{device}"), region)
    }

    pub fn transfer_request_cost(self) -> i64 {
        let count = self.cadences[0].annual;
        2 * count + (count as f64 * 0.75).round_ties_even() as i64
    }

    pub fn annual_requests(self) -> i64 {
        let [_, income, card, atm, login] = self.cadences;
        self.transfer_request_cost() + income.annual + card.annual + 2 * (atm.annual + login.annual)
    }
}

fn quantile(rng: &mut PythonRandom, anchors: &[(f64, f64)]) -> i64 {
    let percentile = rng.random() * 100.;
    let pair = anchors
        .windows(2)
        .find(|pair| percentile < pair[1].0)
        .expect("percentile below 100");
    let [(low, start), (high, end)] = [pair[0], pair[1]];
    (start + (end - start) * (percentile - low) / (high - low)).round_ties_even() as i64
}

pub fn sample_domestic_amount(rng: &mut PythonRandom) -> i64 {
    quantile(rng, &CARD_KRW_ANCHORS)
}

pub fn stable_number(seed: impl Into<i128>, parts: &[&str]) -> u64 {
    let mut tuple = format!("({},", seed.into());
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            tuple.push(',');
        }
        tuple.push(' ');
        let quote = if part.contains('\'') && !part.contains('"') {
            '"'
        } else {
            '\''
        };
        tuple.push(quote);
        for character in part.chars() {
            match character {
                '\t' => tuple.push_str("\\t"),
                '\n' => tuple.push_str("\\n"),
                '\r' => tuple.push_str("\\r"),
                printable if printable == quote || printable == '\\' => {
                    tuple.push('\\');
                    tuple.push(printable);
                }
                printable
                    if printable == ' '
                        || (!printable.is_control() && !printable.is_whitespace()) =>
                {
                    tuple.push(printable)
                }
                escaped => {
                    let code = u32::from(escaped);
                    if code <= 0xff {
                        write!(tuple, "\\x{code:02x}").expect("writing to String");
                    } else {
                        write!(tuple, "\\u{code:04x}").expect("writing to String");
                    }
                }
            }
        }
        tuple.push(quote);
    }
    tuple.push(')');
    let mut hasher = Blake2bVar::new(8).expect("valid BLAKE2b output size");
    hasher.update(tuple.as_bytes());
    let mut digest = [0; 8];
    hasher
        .finalize_variable(&mut digest)
        .expect("eight-byte digest");
    u64::from_be_bytes(digest)
}

pub fn normal_episodes(
    schedule: &Schedule,
    config: &ScheduleConfig,
    seed: impl Into<i128>,
    day: NaiveDate,
    first: NaiveDate,
) -> Vec<Episode> {
    if !config.normal || day < first {
        return Vec::new();
    }
    let seed = seed.into();
    let offset = i64::from(day.ordinal0());
    let year_days = if day.leap_year() { 366 } else { 365 };
    let start_of_day = instant(day, 0, 0, 0);
    let date = day.to_string();
    let blocked = schedule.blocked_days.get(&day);
    let customers: Vec<_> = schedule
        .profiles
        .iter()
        .filter(|(customer, _)| {
            !schedule.dormant.contains(customer)
                && !blocked.is_some_and(|blocked| blocked.contains(customer))
        })
        .collect();
    let mut episodes = Vec::new();
    for (index, (customer, name)) in customers.iter().copied().enumerate() {
        let profile = profile(name);
        let phase = (stable_number(seed, &[customer]) % year_days as u64) as i64;
        let lane = if index + 1 == customers.len() && index % 2 == 0 {
            2
        } else {
            index % 2
        };
        for (activity_index, (mut kind, cadence)) in NORMAL_SCHEDULE_KINDS
            .into_iter()
            .zip(profile.cadences)
            .enumerate()
        {
            let activity_phase = (phase + 73 * activity_index as i64) % year_days;
            if (offset * cadence.annual + activity_phase) % year_days < year_days - cadence.annual {
                continue;
            }
            let mut roles = std::collections::BTreeMap::from([("actor".into(), customer.clone())]);
            let minute = if kind == "normal_transfer" {
                if customers.len() < 2 {
                    continue;
                }
                roles.insert(
                    "receiver".into(),
                    customers[(index + 1) % customers.len()].0.clone(),
                );
                let bucket = stable_number(seed, &[&date, &(index / 2).to_string()]) % 6;
                if stable_number(seed, &[customer, &date, "visit"]) % 4 != 0 {
                    kind = "normal_visit";
                }
                bucket as i64 * 9 + 3 * lane as i64
            } else {
                let slot = stable_number(seed, &[customer, &date]) % 9;
                if kind == "normal_income" {
                    roles.insert("activity".into(), profile.income_activity.into());
                }
                slot as i64 * 6 + [1, 2, 4, 5][activity_index - 1]
            };
            let start =
                start_of_day + TimeDelta::seconds(cadence.hour * 3600 + minute * 60 + phase % 60);
            episodes.push(Episode {
                id: format!("{kind}:{date}:{customer}"),
                kind: kind.into(),
                start,
                roles,
                window: "annual".into(),
                carry_in: false,
            });
        }
    }
    sort_episodes(&mut episodes);
    episodes
}

pub(super) fn profile_amount(profile: &Profile, episode: &Episode, seed: i128) -> i64 {
    profile.amount(
        &episode.kind,
        &mut PythonRandom::seeded(stable_number(seed, &[&episode.id])),
    )
}

pub fn normal_amount(schedule: &Schedule, episode: &Episode, seed: impl Into<i128>) -> i64 {
    let actor = &episode.roles["actor"];
    let (_, name) = schedule
        .profiles
        .iter()
        .find(|(customer, _)| customer == actor)
        .expect("known actor");
    profile_amount(profile(name), episode, seed.into())
}

pub fn estimate_normal_requests(
    schedule: &Schedule,
    config: &ScheduleConfig,
    days: usize,
    include_reserved: bool,
) -> i64 {
    if !config.normal {
        return 0;
    }
    let active = schedule
        .profiles
        .iter()
        .filter(|(customer, _)| include_reserved || !schedule.dormant.contains(customer))
        .map(|(_, name)| profile(name))
        .collect::<Vec<_>>();
    let mut total: i64 = active.iter().map(|profile| profile.annual_requests()).sum();
    if let [only] = active.as_slice() {
        total -= only.transfer_request_cost();
    }
    let blocked = if include_reserved {
        0
    } else {
        let by_customer = schedule
            .profiles
            .iter()
            .map(|(customer, name)| (customer, profile(name)))
            .collect::<std::collections::BTreeMap<_, _>>();
        schedule
            .blocked_days
            .values()
            .flat_map(|customers| customers.difference(&schedule.dormant))
            .map(|customer| by_customer[customer].annual_requests())
            .sum()
    };
    (total as f64 * days as f64 / 365. - blocked as f64 / 365.).round_ties_even() as i64
}
