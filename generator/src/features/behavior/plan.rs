use std::collections::BTreeSet;

use anyhow::{Context as _, Result, ensure};
use chrono::{NaiveDate, Timelike};
use mongodb::bson::{Document, doc};

use crate::shared::{
    bank::Context,
    fixture_clock::{context_document, iso},
    planning::{Instant, instant},
};

pub(super) const SUBJECTS: [&str; 8] = [
    "e", "f", "travel", "phone", "buyer", "house1", "house2", "receiver",
];
pub(super) const FIXTURE_START: i64 = 97_200_000;
pub(super) const VERSION: i32 = 1;
pub(super) const F_ACTIVE_HOURS: [i32; 2] = [8, 22];

#[derive(Clone)]
pub(super) struct Action {
    pub name: String,
    pub at: Instant,
    pub actor: &'static str,
    pub motif: &'static str,
    pub amount: Option<i64>,
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self.motif {
            "velocity" => "E",
            "late_hour" => "F",
            "background" => "normal",
            _ => "lookalike",
        }
    }

    fn parties(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.actor).chain(self.amount.map(|_| "receiver"))
    }

    pub fn context(&self) -> Context {
        let device = 101
            + SUBJECTS
                .iter()
                .position(|&role| role == self.actor)
                .unwrap();
        let mut context = Context::new(
            format!("192.0.2.{}", device - 90),
            "KR-11",
            format!("device-{device}"),
        );
        match self.motif {
            "travel" => {
                context.ip = "198.51.100.17".into();
                context.region = "US".into();
            }
            "new_phone" => context.device = "device-114".into(),
            "household" => context.ip = "192.0.2.55".into(),
            _ => {}
        }
        context
    }

    pub fn document(&self) -> Document {
        doc! {
            "name": &self.name, "at": iso(self.at), "actor": self.actor,
            "motif": self.motif, "amount": self.amount, "context": context_document(&self.context()),
        }
    }
}

pub(super) struct Reservation {
    motif: &'static str,
    start: Instant,
    end: Instant,
    parties: &'static [&'static str],
}

impl Reservation {
    pub fn document(&self) -> Document {
        doc! { "motif": self.motif, "start": iso(self.start), "end": iso(self.end), "parties": self.parties.to_vec() }
    }
}

pub(super) fn fixture_plan(day: NaiveDate) -> Result<(Vec<Action>, Vec<Reservation>)> {
    let next_day = day
        .succ_opt()
        .context("fixture date has no following day")?;
    let first = |hour, minute| instant(day, hour, minute, 0);
    let next = |hour, minute| instant(next_day, hour, minute, 0);
    let action = |name: &str, at, actor, motif, amount| Action {
        name: name.into(),
        at,
        actor,
        motif,
        amount,
    };
    let background = |name, at, actor| action(name, at, actor, "background", None);
    let mut actions = vec![
        background("e_baseline_login", first(9, 59), "e"),
        action(
            "e_baseline_transfer",
            first(10, 0),
            "e",
            "background",
            Some(30_000),
        ),
        background("f_baseline", first(10, 5), "f"),
        background("travel_baseline", first(10, 6), "travel"),
        background("phone_baseline", first(10, 7), "phone"),
        background("buyer_baseline", first(10, 8), "buyer"),
        action("f_anomaly", next(3, 0), "f", "late_hour", None),
        background("e_setup", next(9, 59), "e"),
    ];
    for (index, amount) in [30_000, 30_000, 30_000, 240_000].into_iter().enumerate() {
        actions.push(action(
            &format!("e_{}", index + 1),
            instant(next_day, 10, 0, index as u32 * 15),
            "e",
            "velocity",
            Some(amount),
        ));
    }
    actions.extend([
        background("buyer_setup", next(10, 9), "buyer"),
        action("purchase", next(10, 10), "buyer", "purchase", Some(240_000)),
        action("travel_login", next(11, 0), "travel", "travel", None),
        action("phone_login", next(12, 0), "phone", "new_phone", None),
        action("household_1", next(13, 0), "house1", "household", None),
        action("household_2", next(13, 1), "house2", "household", None),
    ]);
    let reservations = vec![
        Reservation {
            motif: "late_hour",
            start: next(3, 0),
            end: next(3, 0),
            parties: &["f"],
        },
        Reservation {
            motif: "velocity",
            start: next(10, 0),
            end: instant(next_day, 10, 0, 59),
            parties: &["e", "receiver"],
        },
        Reservation {
            motif: "purchase",
            start: next(10, 10),
            end: next(10, 10),
            parties: &["buyer", "receiver"],
        },
        Reservation {
            motif: "travel",
            start: next(11, 0),
            end: next(11, 0),
            parties: &["travel"],
        },
        Reservation {
            motif: "new_phone",
            start: next(12, 0),
            end: next(12, 0),
            parties: &["phone"],
        },
        Reservation {
            motif: "household",
            start: next(13, 0),
            end: next(13, 1),
            parties: &["house1", "house2"],
        },
    ];
    validate_plan(&actions, &reservations)?;
    Ok((actions, reservations))
}

fn validate_plan(actions: &[Action], reservations: &[Reservation]) -> Result<()> {
    ensure!(
        actions
            .iter()
            .map(|action| &action.name)
            .collect::<BTreeSet<_>>()
            .len()
            == actions.len(),
        "fixture action names must be unique"
    );
    ensure!(
        actions.windows(2).all(|pair| pair[0].at <= pair[1].at),
        "fixture clock order must be monotonic"
    );
    for (index, reservation) in reservations.iter().enumerate() {
        ensure!(
            !reservations[index + 1..]
                .iter()
                .any(|other| reservation.start <= other.end
                    && other.start <= reservation.end
                    && reservation
                        .parties
                        .iter()
                        .any(|party| other.parties.contains(party))),
            "fixture episode reservations overlap"
        );
    }
    for action in actions {
        if action.actor == "f" {
            let hour = action.at.hour() as i32;
            let ordinary = (F_ACTIVE_HOURS[0]..F_ACTIVE_HOURS[1]).contains(&hour);
            ensure!(
                ordinary != (action.motif == "late_hour"),
                "time anomaly does not match the holder's configured active hours"
            );
        }
        let active: Vec<_> = reservations
            .iter()
            .filter(|reservation| {
                reservation.start <= action.at
                    && action.at <= reservation.end
                    && action
                        .parties()
                        .any(|party| reservation.parties.contains(&party))
            })
            .collect();
        if action.motif == "background" {
            ensure!(
                active.is_empty(),
                "normal activity overlaps a reserved episode"
            );
        } else {
            ensure!(
                matches!(active.as_slice(), [item] if item.motif == action.motif
                && action.parties().all(|party| item.parties.contains(&party))),
                "fixture action does not match its reserved episode"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use mongodb::bson::Bson;
    use serde_json::json;

    use super::*;
    use crate::shared::planning::digest;

    #[test]
    fn matches_python_fixture_plan() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let (actions, reservations) = fixture_plan(day).unwrap();
        let actions: Vec<_> = actions
            .iter()
            .map(|action| {
                let mut document = action.document();
                document.remove("context");
                Bson::Document(document).into_relaxed_extjson()
            })
            .collect();
        let reservations: Vec<_> = reservations
            .iter()
            .map(|reservation| Bson::Document(reservation.document()).into_relaxed_extjson())
            .collect();
        assert_eq!(
            digest(&json!([actions, reservations])),
            "sha256:fb2d6180d1f9bcfc371b4ea292a16483757ef0cb09da7f556666e8c681566b14"
        );
    }
}
