use chrono::NaiveDate;
use mongodb::bson::{Document, doc};

use crate::shared::{
    fixture_clock::iso,
    planning::{Instant, instant, sample_domestic_amount},
    random::PythonRandom,
};

pub(super) const SUBJECTS: [&str; 4] = ["g", "trip", "online", "normal"];
pub(super) const VERSION: i32 = 1;
pub(super) const HOLDER_ACTIVITY_WINDOW_HOURS: i32 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Login,
    AtmStart,
    AtmWithdraw,
    Card,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::AtmStart => "atm_start",
            Self::AtmWithdraw => "atm_withdraw",
            Self::Card => "card",
        }
    }

    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Login => "/v2.0/ext/auth/login",
            Self::AtmStart => "/atm/v1/session",
            Self::AtmWithdraw => "/atm/v1/cash/withdraw",
            Self::Card => "/card/v1/authorize",
        }
    }
}

pub(super) struct Action {
    pub name: String,
    pub at: Instant,
    pub subject: &'static str,
    pub kind: Kind,
    pub payload: Document,
    pub decline: bool,
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self.subject {
            "g" => "G",
            "normal" => "normal",
            _ => "lookalike",
        }
    }

    pub fn document(&self) -> Document {
        doc! {
            "name": &self.name, "at": iso(self.at), "subject": self.subject,
            "kind": self.kind.name(), "payload": &self.payload, "decline": self.decline,
        }
    }
}

pub(super) fn fixture_plan(day: NaiveDate, seed: i64) -> Vec<Action> {
    let activity = |name: &str, hour, minute, subject, kind, payload| Action {
        name: name.into(),
        at: instant(day, hour, minute, 0),
        subject,
        kind,
        payload,
        decline: false,
    };
    let card =
        |name: &str, minute, subject, merchant: &str, amount: i64, country, online, decline| {
            let domestic = country == "KR";
            let mut payload = doc! {
                "amount": amount.to_string(), "currency": if domestic { "KRW" } else { "USD" },
                "country": country, "merchant_name": merchant, "mcc": "5411",
                "entry_mode": if online { "online" } else { "in_person" },
            };
            if !online {
                let (latitude, longitude) = if domestic {
                    ("37.566500", "126.978000")
                } else {
                    ("40.712800", "-74.006000")
                };
                payload.extend(doc! { "latitude": latitude, "longitude": longitude });
            }
            Action {
                decline,
                ..activity(name, 10, minute, subject, Kind::Card, payload)
            }
        };
    vec![
        activity(
            "g_login",
            9,
            0,
            "g",
            Kind::Login,
            doc! { "region": "KR-11" },
        ),
        activity("g_atm_start", 9, 1, "g", Kind::AtmStart, doc! {}),
        activity(
            "g_atm_withdraw",
            9,
            1,
            "g",
            Kind::AtmWithdraw,
            doc! { "amount": 10_000 },
        ),
        activity(
            "trip_login",
            10,
            0,
            "trip",
            Kind::Login,
            doc! { "region": "US-NY" },
        ),
        card("g_small", 0, "g", "Harbor Market", 5, "US", false, false),
        card("g_large", 1, "g", "Cedar Grocery", 20, "US", false, false),
        card(
            "g_decline",
            2,
            "g",
            "Union Food Hall",
            100,
            "US",
            false,
            true,
        ),
        card(
            "trip_card",
            3,
            "trip",
            "Maple Corner",
            20,
            "US",
            false,
            false,
        ),
        card(
            "online_card",
            4,
            "online",
            "Northside Foods",
            20,
            "US",
            true,
            false,
        ),
        card(
            "normal_card",
            5,
            "normal",
            "River Daily Market",
            sample_domestic_amount(&mut PythonRandom::seeded_int(i128::from(seed))),
            "KR",
            false,
            false,
        ),
    ]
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
        let plan: Vec<_> = fixture_plan(day, 7)
            .iter()
            .map(|action| Bson::Document(action.document()).into_relaxed_extjson())
            .collect();
        assert_eq!(
            digest(&json!(plan)),
            "sha256:4a1e3f6a02d816705a358a0240b7bbbd2a4957a04098bb84da44d8ecdf2381fb"
        );
    }
}
