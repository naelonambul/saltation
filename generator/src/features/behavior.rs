mod plan;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context as _, Result, bail, ensure};
use chrono::{Datelike, NaiveDate, Utc};
use mongodb::bson::{self, Bson, Document, doc};
use serde_json::json;

use self::plan::{
    Action, F_ACTIVE_HOURS, FIXTURE_START, Reservation, SUBJECTS, VERSION, fixture_plan,
};
use crate::shared::{
    bank::{BankClient, bank_tran_id, new_ulid},
    fixture_clock::{
        Dispatch, FixtureClock, Operations, context_document, fixture_roster, iso, label,
        roster_binding,
    },
    planning::instant,
    seed::{BANK_CODE, fixture_mapping, make_customers},
    truth::{RecoveryJournal, TruthStore},
};

const LOGIN: &str = "/v2.0/ext/auth/login";
const TRANSFER: &str = "/v2.0/transfer/withdraw/fin_num";
const OPENING_BALANCE: i64 = 1_000_000;

pub async fn seed_fixture(bank: &BankClient, truth: &TruthStore, seed: i64) -> Result<()> {
    let mut customers = make_customers(seed, SUBJECTS.len(), FIXTURE_START);
    for customer in &mut customers {
        customer.opening_balance = OPENING_BALANCE;
    }
    let customer_rows: Vec<_> = customers.iter().map(|row| json! {
        {
            "customer_no": row.customer_no, "name": row.name, "phone": row.phone,
            "address": row.address, "customer_type": row.customer_type, "password": row.password,
        }
    }).collect();
    bank.seed_customers(&customer_rows).await?;
    let account_rows: Vec<_> = customers
        .iter()
        .map(|row| {
            json! {
                {
                    "customer_no": row.customer_no, "account_no": row.account_no,
                    "atm_pin": row.atm_pin, "opening_balance": row.opening_balance,
                }
            }
        })
        .collect();
    let accounts = bank.seed_accounts(&account_rows).await?;
    let expected = customers
        .iter()
        .map(|row| row.account_no.as_str())
        .collect();
    let fintech = fixture_mapping(&accounts, &expected, "fintech_use_num", |_| true)?;
    let roster = customers
        .iter()
        .map(|row| {
            let mut entry = bson::to_document(row)?;
            entry.insert("fintech_use_num", fintech[row.account_no.as_str()]);
            Ok(entry)
        })
        .collect::<Result<Vec<_>>>()?;
    let customer_numbers: Vec<_> = customers.iter().map(|row| &row.customer_no).collect();
    truth
        .roster
        .delete_many(doc! { "customer_no": { "$in": customer_numbers } })
        .await?;
    truth.add_roster(&roster).await?;
    Ok(())
}

pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    seed: i64,
    day: NaiveDate,
    exited_owner: Option<&str>,
) -> Result<Document> {
    ensure!(
        (1..10_000).contains(&day.year())
            && day.succ_opt().is_some_and(|next| next.year() < 10_000),
        "fixture date has no following day"
    );
    let (actions, reservations) = fixture_plan(day)?;
    let first = iso(instant(day, 9, 58, 0));
    let journal = RecoveryJournal::with_kind(truth, run_id, new_ulid(), "generator-behavior");
    let manifest = journal.claim(doc! {
        "version": VERSION, "seed": seed, "date": day.to_string(), "f_active_hours_kst": F_ACTIVE_HOURS.to_vec(),
        "plan": actions.iter().map(Action::document).collect::<Vec<_>>(),
        "reservations": reservations.iter().map(Reservation::document).collect::<Vec<_>>(),
    }, exited_owner).await?;
    let result = async {
        if manifest.get_bool("completed").unwrap_or(false) {
            return Ok(manifest.get_document("summary")?.clone());
        }
        let people = fixture_roster(truth, &SUBJECTS, FIXTURE_START, "behavior fixture roster is incomplete").await?;
        let binding = roster_binding(&people, &["customer_no", "account_no", "phone", "fintech_use_num", "name"])?;
        let progress = manifest.get_document("progress").cloned().unwrap_or_default();
        ensure!(progress.is_empty() || progress.get_str("roster_binding")? == binding, "behavior fixture roster changed");
        let mut proof = BehaviorRun {
            clock: FixtureClock { bank, journal: &journal, progress },
            ops: Operations { journal: &journal, records: manifest.get_document("operations")?.clone() },
            people, tokens: BTreeMap::new(),
        };
        if proof.clock.progress.is_empty() {
            proof.clock.save(doc! {
                "current": &first, "intended": Bson::Null, "paused": false, "business_start": &first,
                "roster_binding": binding, "started_at": iso(Utc::now()),
            }).await?;
        }
        if let Err(error) = proof.execute(&actions).await {
            let summary = proof.summary(&actions, seed, false)?;
            proof.clock.save(doc! { "last_summary": summary }).await?;
            return Err(error);
        }
        let summary = proof.summary(&actions, seed, true)?;
        journal.finish(Some(summary.clone())).await?;
        Ok(summary)
    }.await;
    journal.release().await?;
    result
}

struct BehaviorRun<'a> {
    clock: FixtureClock<'a>,
    ops: Operations<'a>,
    people: BTreeMap<&'static str, Document>,
    tokens: BTreeMap<&'static str, String>,
}

impl BehaviorRun<'_> {
    async fn execute(&mut self, actions: &[Action]) -> Result<()> {
        ensure!(
            !self
                .ops
                .records
                .keys()
                .any(|name| self.ops.state(name) == Some("unconfirmed")),
            "unconfirmed behavior operation requires diagnosis"
        );
        for action in actions {
            if self.ops.state(&action.name) == Some("succeeded") {
                continue;
            }
            self.clock.move_clock(action.at).await?;
            self.prepare(action).await?;
            if action.amount.is_some() && !self.tokens.contains_key(action.actor) {
                let name = (1..)
                    .map(|attempt| format!("{}_recovery_{attempt}", action.name))
                    .find(|name| self.ops.state(name) != Some("succeeded"))
                    .unwrap();
                let recovery = Action {
                    name,
                    amount: None,
                    ..action.clone()
                };
                self.prepare(&recovery).await?;
                self.dispatch(&recovery).await?;
            }
            self.dispatch(action).await?;
        }
        Ok(())
    }

    async fn prepare(&mut self, action: &Action) -> Result<()> {
        if self.ops.records.contains_key(&action.name) {
            return Ok(());
        }
        let rid = new_ulid();
        let sender = &self.people[action.actor];
        let run = &self.ops.journal.run_id;
        let role_label = action.label();
        let scope = if role_label == "normal" {
            format!("normal:{}", action.actor)
        } else {
            action.motif.to_owned()
        };
        let (kind, subject) = if action.amount.is_some() {
            ("account", sender.get_str("account_no")?)
        } else {
            ("customer", sender.get_str("customer_no")?)
        };
        let mut labels = vec![label(
            &rid,
            kind,
            subject,
            role_label,
            run,
            action.motif,
            &scope,
        )?];
        let (endpoint, payload) = if let Some(amount) = action.amount {
            let receiver = &self.people["receiver"];
            labels.push(label(
                &rid,
                "account",
                receiver.get_str("account_no")?,
                "normal",
                run,
                "background",
                "normal:receiver",
            )?);
            (
                TRANSFER,
                doc! {
                    "transaction_key": bank_tran_id(), "fintech_use_num": sender.get_str("fintech_use_num")?,
                    "to_account": receiver.get_str("account_no")?, "to_name": receiver.get_str("name")?,
                    "amount": amount, "tran_dtime": action.at.format("%Y%m%d%H%M%S").to_string(),
                    "memo": "결제", "bank_code": BANK_CODE,
                },
            )
        } else {
            (LOGIN, doc! { "phone": sender.get_str("phone")? })
        };
        self.ops.prepare(&action.name, doc! {
            "state": "prepared", "actor": action.actor, "business_time": iso(action.at), "request_id": rid,
            "endpoint": endpoint, "context": context_document(&action.context()), "payload": payload, "labels": labels,
        }).await
    }

    async fn dispatch(&mut self, action: &Action) -> Result<()> {
        ensure!(
            self.ops.state(&action.name) == Some("prepared"),
            "behavior operation {} is not prepared",
            action.name
        );
        let is_login = self.ops.record(&action.name)?.get_str("endpoint")? == LOGIN;
        self.clock.gate().await?;
        ensure!(
            self.clock.clock().await? == action.at,
            "bank clock changed before behavior fixture dispatch"
        );
        let op = self.ops.dispatch(&action.name, "prepared").await?;
        if self.send(action.actor, is_login, &op).await.is_err() {
            bail!("outcome for {} is unconfirmed", action.name);
        }
        self.ops
            .transition(&action.name, "unconfirmed", "succeeded")
            .await
    }

    async fn send(&mut self, actor: &'static str, is_login: bool, op: &Dispatch) -> Result<()> {
        if is_login {
            let token = self
                .clock
                .bank
                .login(
                    &op.request_id,
                    op.payload.get_str("phone")?,
                    self.people[actor].get_str("password")?,
                    &op.context,
                )
                .await?;
            ensure!(!token.is_empty(), "missing access token");
            self.tokens.insert(actor, token);
        } else {
            let token = self.tokens.get(actor).context("missing access token")?;
            ensure!(
                op.transfer(self.clock.bank, token).await?,
                "transfer was not approved"
            );
        }
        Ok(())
    }

    fn summary(&self, actions: &[Action], seed: i64, finished: bool) -> Result<Document> {
        let mut instances = BTreeMap::new();
        let motifs: BTreeSet<_> = actions
            .iter()
            .filter(|action| action.motif != "background")
            .map(|action| action.motif)
            .collect();
        for motif in motifs {
            let mut group = actions
                .iter()
                .filter(|action| action.motif == motif)
                .peekable();
            if let Some(label) = group.peek().map(|action| action.label())
                && group.all(|action| self.ops.state(&action.name) == Some("succeeded"))
            {
                *instances.entry(label.to_owned()).or_insert(0) += 1;
            }
        }
        let count = |state| {
            self.ops
                .records
                .keys()
                .filter(|name| self.ops.state(name) == Some(state))
                .count() as i32
        };
        let recovery = self
            .ops
            .records
            .keys()
            .filter(|name| {
                self.ops.state(name) != Some("prepared")
                    && !actions.iter().any(|action| action.name == **name)
            })
            .count() as i32;
        let progress = &self.clock.progress;
        Ok(doc! {
            "run_id": &self.ops.journal.run_id, "seed": seed, "fixture_version": VERSION,
            "business_start": progress.get_str("business_start")?, "business_end": progress.get_str("current")?,
            "started_at": progress.get_str("started_at")?, "finished_at": finished.then(|| iso(Utc::now())),
            "attempted": self.ops.records.len() as i32 - count("prepared"),
            "completed": count("succeeded"), "unresolved": count("unconfirmed"), "recovery_logins": recovery,
            "instances": bson::to_document(&instances)?, "requests": self.ops.requests()?,
        })
    }
}
