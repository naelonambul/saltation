use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::Episode;

const DAY: i64 = 86_400;
pub const PRIOR_DAY: [&str; 7] = ["A", "E", "F", "travel", "trip", "new_phone", "purchase"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub name: String,
    pub op: String,
    pub actor: String,
    pub offset: i64,
    pub args: Map<String, Value>,
    pub peer: Option<String>,
    pub label: Option<String>,
    pub peer_label: Option<String>,
    pub context: BTreeMap<String, String>,
}

impl Step {
    fn new(name: impl Into<String>, op: &str, actor: &str, offset: i64, label: &str) -> Self {
        Self {
            name: name.into(),
            op: op.into(),
            actor: actor.into(),
            offset,
            args: Map::new(),
            peer: None,
            label: Some(label.into()),
            peer_label: None,
            context: BTreeMap::new(),
        }
    }

    fn args(mut self, args: Value) -> Self {
        self.args = args
            .as_object()
            .expect("step arguments are an object")
            .clone();
        self
    }

    fn peer(mut self, peer: &str, label: Option<&str>) -> Self {
        self.peer = Some(peer.into());
        self.peer_label = label.map(str::to_owned);
        self
    }

    fn context(mut self, entries: &[(&str, &str)]) -> Self {
        self.context.extend(
            entries
                .iter()
                .map(|&(key, value)| (key.into(), value.into())),
        );
        self
    }
}

const TRAVEL: [(&str, &str); 2] = [("ip", "198.51.100.17"), ("region", "US-NY")];
const MULE: [(&str, &str); 2] = [("ip", "192.0.2.80"), ("device", "device-180")];
const HOUSEHOLD: [(&str, &str); 1] = [("ip", "192.0.2.55")];

fn cash(action: Step, amount: i64) -> [Step; 2] {
    let mut start = action.clone();
    start.name = format!("{}_start", action.name);
    start.op = "atm_start".into();
    [start, action.args(json!({"amount": amount}))]
}

pub(super) fn card_args(
    amount: Value,
    merchant: &str,
    country: &str,
    online: bool,
) -> Map<String, Value> {
    let domestic = country == "KR";
    let mut args = Map::from_iter([
        ("amount".into(), amount),
        (
            "currency".into(),
            json!(if domestic { "KRW" } else { "USD" }),
        ),
        ("merchant_name".into(), json!(merchant)),
        ("mcc".into(), json!("5411")),
        ("country".into(), json!(country)),
        (
            "entry_mode".into(),
            json!(if online { "online" } else { "in_person" }),
        ),
    ]);
    if !online {
        let (latitude, longitude) = if domestic {
            ("37.566500", "126.978000")
        } else {
            ("40.712800", "-74.006000")
        };
        args.insert("latitude".into(), json!(latitude));
        args.insert("longitude".into(), json!(longitude));
    }
    args
}

fn card(mut action: Step, amount: i64, merchant: &str, country: &str, online: bool) -> Step {
    action.args = card_args(json!(amount), merchant, country, online);
    action
}

fn takeover(actor: &str, receiver: &str) -> Vec<Step> {
    let device = format!("device-{actor}-2");
    let action = |name: &str, op, offset| {
        Step::new(name, op, actor, offset, "A")
            .context(&TRAVEL)
            .context(&[("device", &device)])
    };
    let mut actions = (0..3)
        .map(|index| action(&format!("bad_login_{}", index + 1), "bad_login", index * 10))
        .collect::<Vec<_>>();
    actions.extend([
        action("reset_request", "reset_request", 30),
        Step::new("sms", "sms", actor, 31, "A"),
        action("reset_confirm", "reset_confirm", 40),
        action("login", "login", 50),
        action("payee", "payee", 60).peer(receiver, None),
        action("transfer", "transfer", 75)
            .peer(receiver, Some("normal"))
            .args(json!({"amount": 1_500_000})),
    ]);
    actions
}

fn victims_and_mule(roles: &BTreeMap<String, String>) -> Vec<Step> {
    let mule = &roles["mule"];
    let mut actions = vec![Step::new("mule_login", "login", mule, 295, "C").context(&MULE)];
    for (index, role) in ["victim_1", "victim_2"].into_iter().enumerate() {
        let Some(victim) = roles.get(role) else {
            continue;
        };
        let offset = index as i64 * 30;
        let open = format!("{role}_open");
        let identity = format!("{role}_identity");
        let action = |suffix, op, delay, label| {
            Step::new(
                format!("{role}_{suffix}"),
                op,
                victim,
                offset + delay,
                label,
            )
        };
        actions.extend([
            action("login", "login", 0, "normal"),
            action("open", "term_open", 10, "normal")
                .args(json!({"amount": 1_000_000, "terms_id": 2})),
            action("identity", "term_identity", 290, "B").args(json!({"open_step": open})),
            action("close", "term_close", 300, "B")
                .args(json!({"open_step": open, "identity_step": identity})),
            action("payee", "payee", 305, "B").peer(mule, Some("C")),
            action("transfer", "transfer", 310, "B")
                .peer(mule, Some("C"))
                .args(json!({"amount": 300_000})),
        ]);
        actions.extend(cash(action("withdraw", "atm_withdraw", 315, "B"), 700_000));
    }
    actions.extend([
        Step::new("mule_settlement", "inbound", mule, 350, "C")
            .args(json!({"amount": 450_000, "sender_kind": "settlement"})),
        Step::new("mule_inbound", "inbound", mule, 360, "C")
            .args(json!({"amount": 200_000, "sender_kind": "unrelated"})),
    ]);
    actions.extend(cash(
        Step::new("mule_withdraw", "atm_withdraw", mule, 370, "C"),
        900_000,
    ));
    actions
}

fn split_deposits(actor: &str, second: &str) -> Vec<Step> {
    let mut actions = Vec::with_capacity(24);
    for day in 0..3 {
        for (index, customer) in [actor, second].into_iter().enumerate() {
            for deposit in 1..=2 {
                let name = format!("deposit_{}_{}_{deposit}", day + 1, index + 1);
                actions.extend(cash(
                    Step::new(name, "atm_deposit", customer, day * DAY, "D"),
                    4_800_000,
                ));
            }
        }
    }
    actions
}

fn foreign_card_misuse(actor: &str) -> Vec<Step> {
    let action = |name, op, offset| Step::new(name, op, actor, offset, "G");
    let domestic = [("region", "KR-11")];
    let mut actions = vec![action("login", "login", 0).context(&domestic)];
    actions.extend(cash(
        action("withdraw", "atm_withdraw", 60).context(&domestic),
        10_000,
    ));
    let mut declined = card(
        action("declined_card", "card", 3900),
        200_000,
        "Metro Luxury Goods",
        "US",
        false,
    );
    declined.args.insert("expect_declined".into(), json!(true));
    actions.extend([
        card(
            action("small_card", "card", 3600),
            5,
            "Harbor Market",
            "US",
            false,
        ),
        card(
            action("large_card", "card", 3780),
            20,
            "Cedar Grocery",
            "US",
            false,
        ),
        card(
            action("online_card", "card", 3840),
            20,
            "Union Food Hall",
            "US",
            true,
        ),
        declined,
    ]);
    actions
}

fn actor_steps(kind: &str, actor: &str, roles: &BTreeMap<String, String>) -> Vec<Step> {
    let login = || Step::new("login", "login", actor, 0, "normal");
    let balance = || Step::new("balance", "balance", actor, 10, "normal");
    match kind {
        "A" => takeover(actor, &roles["receiver"]),
        "D" => split_deposits(actor, &roles["second"]),
        "E" => {
            let mut actions = vec![login()];
            actions.extend(
                [30_000, 30_000, 30_000, 240_000]
                    .into_iter()
                    .enumerate()
                    .map(|(index, amount)| {
                        Step::new(
                            format!("transfer_{}", index + 1),
                            "transfer",
                            actor,
                            60 + index as i64 * 15,
                            "E",
                        )
                        .peer(&roles["receiver"], Some("normal"))
                        .args(json!({"amount": amount}))
                    }),
            );
            actions
        }
        "F" => vec![Step::new("login", "login", actor, 0, "F")],
        "G" => foreign_card_misuse(actor),
        "travel" => vec![Step::new("login", "login", actor, 0, "lookalike").context(&TRAVEL)],
        "trip" => vec![
            Step::new("login", "login", actor, 3600, "lookalike").context(&TRAVEL),
            card(
                Step::new("card", "card", actor, 3780, "lookalike"),
                20,
                "Maple Corner",
                "US",
                false,
            ),
        ],
        "online" => vec![card(
            Step::new("card", "card", actor, 3840, "lookalike"),
            20,
            "Northside Foods",
            "US",
            true,
        )],
        "new_phone" => vec![
            Step::new("login", "login", actor, 0, "lookalike")
                .context(&[("device", &format!("device-{actor}-2"))]),
        ],
        "household" => vec![
            Step::new("login", "login", actor, 0, "lookalike").context(&HOUSEHOLD),
            Step::new("second_login", "login", &roles["second"], 60, "lookalike")
                .context(&HOUSEHOLD),
        ],
        "purchase" | "normal_transfer" | "normal_visit" => {
            let (amount, label) = if kind == "purchase" {
                (240_000, "lookalike")
            } else {
                (30_000, "normal")
            };
            let mut actions = vec![login()];
            if kind == "normal_visit" {
                actions.push(balance());
            }
            actions.push(
                Step::new("transfer", "transfer", actor, 60, label)
                    .peer(&roles["receiver"], Some("normal"))
                    .args(json!({"amount": amount})),
            );
            actions
        }
        "normal_income" => {
            let sender_kind = roles.get("activity").map_or("salary", String::as_str);
            let amount = match sender_kind {
                "salary" => 2_500_000,
                "settlement" => 450_000,
                "unrelated" => 200_000,
                _ => panic!("unknown income activity: {sender_kind}"),
            };
            vec![
                Step::new("inbound", "inbound", actor, 0, "normal")
                    .args(json!({"amount": amount, "sender_kind": sender_kind})),
            ]
        }
        "normal_card" => vec![card(
            Step::new("card", "card", actor, 0, "normal"),
            9_000,
            "River Daily Market",
            "KR",
            false,
        )],
        "normal_atm" => cash(
            Step::new("withdraw", "atm_withdraw", actor, 0, "normal"),
            30_000,
        )
        .into(),
        "normal_login_balance" => vec![login(), balance()],
        _ => panic!("unknown Stage 6 episode kind: {kind}"),
    }
}

pub fn steps(episode: &Episode) -> Vec<Step> {
    let roles = &episode.roles;
    let mut actions = if episode.kind == "BC" {
        let mut actions = victims_and_mule(roles);
        if episode.window == "live" && lifecycle_fixture_pacing() {
            for step in &mut actions {
                if step.offset >= 290 {
                    step.offset -= 245;
                }
            }
        }
        actions
    } else {
        let actor = &roles["actor"];
        let mut actions = actor_steps(&episode.kind, actor, roles);
        if PRIOR_DAY.contains(&episode.kind.as_str()) {
            let setup = match (episode.kind.as_str(), episode.window.as_str()) {
                ("F", "live") => -41 * 3600,
                ("F", _) => -17 * 3600,
                _ => -DAY,
            };
            actions.push(Step::new("home_baseline", "login", actor, setup, "normal"));
            if episode.kind == "E" {
                actions.push(
                    Step::new("baseline_transfer", "transfer", actor, setup + 60, "normal")
                        .peer(&roles["receiver"], Some("normal"))
                        .args(json!({"amount": 30_000})),
                );
            }
        }
        actions
    };
    actions.sort_by_key(|step| step.offset);
    actions
}

pub fn lifecycle_fixture_pacing() -> bool {
    std::env::var("SALTATION_GEN_LIFECYCLE_PROOF").as_deref() == Ok("1")
}
