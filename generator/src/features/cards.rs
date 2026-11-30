mod plan;

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, bail, ensure};
use chrono::{Datelike, NaiveDate, Utc};
use mongodb::bson::{Bson, Document, doc};
use serde_json::{Value, json};

use self::plan::{Action, HOLDER_ACTIVITY_WINDOW_HOURS, Kind, SUBJECTS, VERSION, fixture_plan};
use crate::shared::{
    bank::{BankClient, Context, atm_idempotency_key, new_ulid},
    fixture_clock::{
        Dispatch, FixtureClock, Operations, context_document, fixture_roster, iso, label, number,
        roster_binding,
    },
    persona::home_context,
    planning::{NORMAL_CARD_ANNUAL_CAP, instant},
    seed::{CARD_FIXTURE_START, CARD_NETWORK_ID, make_terminals},
    truth::{RecoveryJournal, TruthStore},
};

pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    seed: i64,
    day: NaiveDate,
    exited_owner: Option<&str>,
) -> Result<Document> {
    let plan = fixture_plan(day, seed);
    let start = iso(instant(day, 8, 59, 0));
    let journal = RecoveryJournal::with_kind(truth, run_id, new_ulid(), "generator-cards");
    let manifest = journal
        .claim(
            doc! {
                "seed": seed, "version": VERSION, "day": day.to_string(),
                "normal_card_annual_cap": NORMAL_CARD_ANNUAL_CAP as i32,
                "holder_activity_window_hours": HOLDER_ACTIVITY_WINDOW_HOURS,
                "plan": plan.iter().map(Action::document).collect::<Vec<_>>(),
            },
            exited_owner,
        )
        .await?;
    let result = async {
        if manifest.get_bool("completed").unwrap_or(false) {
            return Ok(manifest.get_document("summary")?.clone());
        }
        let people = fixture_roster(truth, &SUBJECTS, CARD_FIXTURE_START, "the reserved card fixture roster is incomplete").await?;
        ensure!(people.values().all(|row| row.get_str("card_no").is_ok_and(|card| !card.is_empty())),
            "the fixture requires a seeded card for every account");
        let mut normal_counts = BTreeMap::new();
        for action in &plan {
            if action.kind == Kind::Card && action.label() == "normal" {
                let key = (people[action.subject].get_str("customer_no")?, action.at.year());
                *normal_counts.entry(key).or_insert(0) += 1;
            }
        }
        ensure!(normal_counts.values().all(|&count| count <= NORMAL_CARD_ANNUAL_CAP),
            "normal card actions exceed the annual cap");
        let binding = roster_binding(&people, &["customer_no", "account_no", "card_no", "phone"])?;
        let progress = manifest.get_document("progress").cloned().unwrap_or_default();
        ensure!(progress.is_empty() || progress.get_str("roster_binding")? == binding,
            "the reserved synthetic card mapping changed");
        let mut proof = CardRun {
            clock: FixtureClock { bank, journal: &journal, progress },
            ops: Operations { journal: &journal, records: manifest.get_document("operations")?.clone() },
            truth, people, atm_token: None, card_token: None,
        };
        if proof.clock.progress.is_empty() {
            proof.clock.save(doc! {
                "current": &start, "business_start": &start, "intended": Bson::Null, "paused": false,
                "roster_binding": binding, "seed": seed, "started_at": iso(Utc::now()),
            }).await?;
        }
        if let Err(error) = proof.execute(&plan).await {
            let summary = proof.summary(&plan, false)?;
            proof.clock.save(doc! { "last_summary": summary }).await?;
            return Err(error);
        }
        let summary = proof.summary(&plan, true)?;
        journal.finish(Some(summary.clone())).await?;
        Ok(summary)
    }.await;
    journal.release().await?;
    result
}

struct CardRun<'a> {
    clock: FixtureClock<'a>,
    ops: Operations<'a>,
    truth: &'a TruthStore,
    people: BTreeMap<&'static str, Document>,
    atm_token: Option<String>,
    card_token: Option<String>,
}

fn network_context() -> Context {
    Context::new("192.0.2.10", "KR-11", "card-network")
}

impl CardRun<'_> {
    fn terminal(&self, name: &str) -> bool {
        matches!(self.ops.state(name), Some("succeeded" | "declined"))
    }

    async fn execute(&mut self, plan: &[Action]) -> Result<()> {
        if let Some(name) = self
            .ops
            .records
            .keys()
            .find(|name| self.ops.state(name) == Some("unconfirmed"))
        {
            bail!("unconfirmed operation {name} requires diagnosis");
        }
        for action in plan {
            if self.terminal(&action.name) {
                continue;
            }
            self.clock.move_clock(action.at).await?;
            if action.kind == Kind::Card && self.card_token.is_none() {
                self.clock.gate().await?;
                let credential = self
                    .truth
                    .card_networks
                    .find_one(doc! { "_id": CARD_NETWORK_ID })
                    .await?;
                let secret = credential
                    .as_ref()
                    .and_then(|row| row.get_str("client_secret").ok())
                    .filter(|secret| !secret.is_empty())
                    .context("the seeded card network credential is missing")?;
                self.card_token = Some(
                    self.clock
                        .bank
                        .client_token(
                            CARD_NETWORK_ID,
                            secret,
                            Some("card"),
                            None,
                            Some(&network_context()),
                        )
                        .await?,
                );
            }
            if action.kind == Kind::AtmWithdraw && self.atm_token.is_none() {
                let name = (1..)
                    .map(|attempt| format!("{}_refresh_{attempt}", action.name))
                    .find(|name| self.ops.state(name) != Some("succeeded"))
                    .unwrap();
                let refresh = Action {
                    name,
                    at: action.at,
                    subject: action.subject,
                    kind: Kind::AtmStart,
                    payload: doc! {},
                    decline: false,
                };
                self.dispatch(&refresh).await?;
            }
            self.dispatch(action).await?;
        }
        Ok(())
    }

    async fn dispatch(&mut self, action: &Action) -> Result<()> {
        let row = &self.people[action.subject];
        if !self.ops.records.contains_key(&action.name) {
            let rid = new_ulid();
            let mut payload = action.payload.clone();
            let mut context = if action.kind == Kind::Card {
                network_context()
            } else {
                home_context(row.get_str("customer_no")?)
            };
            let (kind, subject) = if action.kind == Kind::Login {
                context.region = payload.get_str("region")?.into();
                payload.insert("phone", row.get_str("phone")?);
                ("customer", row.get_str("customer_no")?)
            } else {
                ("account", row.get_str("account_no")?)
            };
            if matches!(action.kind, Kind::Card | Kind::AtmWithdraw) {
                payload.insert("idempotency_key", atm_idempotency_key());
            }
            if matches!(action.kind, Kind::AtmStart | Kind::AtmWithdraw) {
                let terminal = make_terminals().remove(0);
                context.region = terminal.region;
                if action.kind == Kind::AtmStart {
                    payload.extend(
                        doc! { "terminal_id": terminal.terminal_id, "account_no": subject },
                    );
                }
            }
            let label = label(
                &rid,
                kind,
                subject,
                action.label(),
                &self.ops.journal.run_id,
                action.label(),
                action.subject,
            )?;
            self.ops.prepare(&action.name, doc! {
                "request_id": rid, "endpoint": action.kind.endpoint(), "context": context_document(&context),
                "payload": payload, "actor": action.subject, "business_time": iso(action.at),
                "labels": [label], "state": "prepared",
            }).await?;
        }
        ensure!(
            self.ops.state(&action.name) == Some("prepared"),
            "operation {} is not prepared",
            action.name
        );
        self.clock.gate().await?;
        ensure!(
            self.clock.clock().await? == action.at,
            "bank clock changed before card fixture dispatch"
        );
        let op = self.ops.dispatch(&action.name, "prepared").await?;
        let outcome = self
            .send(action, &op)
            .await
            .ok()
            .with_context(|| format!("outcome for {} is unconfirmed", action.name))?;
        self.ops
            .transition(&action.name, "unconfirmed", outcome)
            .await?;
        self.clock
            .save(doc! { "last_summary": { "attempts": self.counts() } })
            .await
    }

    async fn send(&mut self, action: &Action, op: &Dispatch) -> Result<&'static str> {
        let row = &self.people[action.subject];
        let bank = self.clock.bank;
        let Dispatch {
            request_id: rid,
            context,
            payload,
        } = op;
        match action.kind {
            Kind::Login => {
                let token = bank
                    .login(
                        rid,
                        payload.get_str("phone")?,
                        row.get_str("password")?,
                        context,
                    )
                    .await?;
                ensure!(!token.is_empty(), "missing login result");
            }
            Kind::AtmStart => {
                let (status, body) = bank
                    .atm_start_session(
                        rid,
                        payload.get_str("terminal_id")?,
                        payload.get_str("account_no")?,
                        row.get_str("atm_pin")?,
                        context,
                    )
                    .await?;
                ensure!(
                    status == 200 && body["rsp_code"] == "A0000",
                    "ATM session result was not successful"
                );
                self.atm_token = Some(
                    body["atm_session_token"]
                        .as_str()
                        .filter(|token| !token.is_empty())
                        .context("ATM session result was not successful")?
                        .into(),
                );
            }
            Kind::AtmWithdraw => {
                let token = self
                    .atm_token
                    .as_deref()
                    .context("missing ATM session token")?;
                let (status, body) = bank
                    .atm_withdraw(
                        rid,
                        token,
                        payload.get_str("idempotency_key")?,
                        number(payload, "amount")?,
                        context,
                    )
                    .await?;
                ensure!(
                    status == 200 && body["rsp_code"] == "A0000",
                    "ATM withdrawal result was not successful"
                );
            }
            Kind::Card => {
                let mut wire = serde_json::to_value(payload)?;
                wire["card_no"] = json!(row.get_str("card_no")?);
                let token = self
                    .card_token
                    .as_deref()
                    .context("missing card network token")?;
                let (status, body) = bank.card_authorize(rid, token, context, &wire).await?;
                return card_outcome(status, &body, payload, action.decline);
            }
        }
        Ok("succeeded")
    }

    fn counts(&self) -> Document {
        let count = |state| {
            self.ops
                .records
                .keys()
                .filter(|name| self.ops.state(name) == Some(state))
                .count() as i32
        };
        doc! {
            "attempted": self.ops.records.len() as i32 - count("prepared"),
            "completed": count("succeeded"), "declined": count("declined"), "unresolved": count("unconfirmed"),
        }
    }

    fn summary(&self, plan: &[Action], finished: bool) -> Result<Document> {
        let mut instances = BTreeMap::new();
        for subject in SUBJECTS {
            let mut actions = plan
                .iter()
                .filter(|action| action.subject == subject)
                .peekable();
            if let Some(label) = actions.peek().map(|action| action.label())
                && actions.all(|action| self.terminal(&action.name))
            {
                *instances.entry(label.to_owned()).or_insert(0) += 1;
            }
        }
        let progress = &self.clock.progress;
        Ok(doc! {
            "run_id": &self.ops.journal.run_id, "fixture_version": VERSION, "seed": progress.get("seed").context("missing seed")?,
            "business_start": progress.get_str("business_start")?, "business_end": progress.get_str("current")?,
            "started_at": progress.get_str("started_at")?, "finished_at": finished.then(|| iso(Utc::now())),
            "attempts": self.counts(), "instances": mongodb::bson::to_document(&instances)?, "requests": self.ops.requests()?,
        })
    }
}

fn card_outcome(
    status: u16,
    body: &Value,
    payload: &Document,
    decline: bool,
) -> Result<&'static str> {
    let rate = match (payload.get_str("country")?, payload.get_str("currency")?) {
        ("KR", "KRW") => 1,
        ("US", "USD") => 1_300,
        _ => bail!("invalid fixture country or currency"),
    };
    let krw = payload
        .get_str("amount")?
        .parse::<i64>()?
        .checked_mul(rate)
        .filter(|amount| (1..=999_999_999_999).contains(amount))
        .context("invalid fixture card amount")?;
    let (expected_status, rsp, bank_rsp, reason, outcome) = if decline {
        (
            422,
            "A0004",
            "405",
            json!("insufficient_balance"),
            "declined",
        )
    } else {
        (200, "A0000", "000", Value::Null, "succeeded")
    };
    ensure!(
        status == expected_status
            && body["approved"] == !decline
            && body["rsp_code"] == rsp
            && body["bank_rsp_code"] == bank_rsp
            && body.get("decline_reason") == Some(&reason)
            && body["krw_amount"]
                .as_str()
                .and_then(|amount| amount.parse::<i64>().ok())
                == Some(krw),
        "card decision does not match the fixture"
    );
    Ok(outcome)
}
