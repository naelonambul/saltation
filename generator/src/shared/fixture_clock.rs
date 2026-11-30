use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use chrono::{DateTime, SecondsFormat, Timelike};
use mongodb::bson::{Bson, Document, doc};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    bank::{BankClient, Context},
    planning::{Instant, KST},
    truth::{Label, RecoveryJournal, TruthStore},
};

const PAUSE: i64 = 50_000;
const RESUME: i64 = 10_000;

pub(crate) fn iso<T: chrono::TimeZone>(time: DateTime<T>) -> String
where
    T::Offset: std::fmt::Display,
{
    let precision = if time.nanosecond() / 1_000 == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    time.to_rfc3339_opts(precision, false)
}

fn backfill_instant(state: &Value) -> Option<Instant> {
    if state["mode"] != "BACKFILL" {
        return None;
    }
    DateTime::parse_from_rfc3339(state["business_time"].as_str()?)
        .ok()
        .map(|time| time.with_timezone(&KST))
}

pub(crate) async fn backfill_time(bank: &BankClient, mode_error: &str) -> Result<Instant> {
    let state = bank.clock().await?;
    ensure!(state["mode"] == "BACKFILL", "{mode_error}");
    backfill_instant(&state).context("invalid bank business time")
}

pub(crate) struct FixtureClock<'a> {
    pub bank: &'a BankClient,
    pub journal: &'a RecoveryJournal,
    pub progress: Document,
}

impl FixtureClock<'_> {
    pub async fn save(&mut self, fields: Document) -> Result<()> {
        let mut progress = self.progress.clone();
        progress.extend(fields);
        self.journal.save_progress(progress.clone()).await?;
        self.progress = progress;
        Ok(())
    }

    pub async fn gate(&mut self) -> Result<()> {
        if self.progress.get_bool("observing_backlog").unwrap_or(false) {
            self.save(doc! { "paused": true, "observing_backlog": false })
                .await?;
        }
        loop {
            let paused = self.progress.get_bool("paused")?;
            if !paused {
                self.save(doc! { "observing_backlog": true }).await?;
            }
            let backlog = self.bank.outbox_backlog().await?;
            if paused && backlog < RESUME {
                self.save(doc! { "paused": false }).await?;
                return Ok(());
            }
            if !paused {
                let pause = backlog > PAUSE;
                self.save(doc! { "paused": pause, "observing_backlog": false })
                    .await?;
                if !pause {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    pub async fn clock(&self) -> Result<Instant> {
        backfill_time(self.bank, "fixture requires a bank in BACKFILL").await
    }

    pub async fn move_clock(&mut self, target: Instant) -> Result<()> {
        let current = DateTime::parse_from_rfc3339(self.progress.get_str("current")?)?;
        let intended = self
            .progress
            .get_str("intended")
            .ok()
            .map(DateTime::parse_from_rfc3339)
            .transpose()?;
        ensure!(
            target >= current && intended.is_none_or(|time| time == target),
            "clock checkpoint does not match the next planned action"
        );
        self.gate().await?;
        let observed = self.clock().await?;
        ensure!(
            intended.is_some() || observed == current,
            "bank clock changed outside the fixture"
        );
        ensure!(
            observed == current || observed == target,
            "bank clock drifted or overshot the intended instant"
        );
        if target != current {
            let target_time = iso(target);
            if intended.is_none() {
                self.save(doc! { "intended": &target_time }).await?;
            }
            if observed != target {
                let state = self.bank.clock_set(&target_time).await?;
                ensure!(
                    backfill_instant(&state) == Some(target) || self.clock().await? == target,
                    "bank clock advance does not match the intended instant"
                );
            }
            self.save(doc! { "current": target_time, "intended": Bson::Null })
                .await?;
        }
        Ok(())
    }
}

pub(crate) async fn fixture_roster(
    truth: &TruthStore,
    subjects: &[&'static str],
    start: i64,
    missing: &str,
) -> Result<BTreeMap<&'static str, Document>> {
    let mut roster = BTreeMap::new();
    for row in truth.load_roster().await? {
        roster.insert(row.get_str("customer_no")?.to_owned(), row);
    }
    let mut people = BTreeMap::new();
    let mut accounts = BTreeSet::new();
    for (index, &subject) in subjects.iter().enumerate() {
        let row = roster
            .remove(&format!("C{:08}", start + index as i64))
            .context(missing.to_owned())?;
        ensure!(
            accounts.insert(row.get_str("account_no")?.to_owned()),
            "fixture accounts must be distinct"
        );
        people.insert(subject, row);
    }
    Ok(people)
}

pub(crate) fn roster_binding(people: &BTreeMap<&str, Document>, keys: &[&str]) -> Result<String> {
    fn quote(value: &str) -> Result<String> {
        let mut escaped = String::new();
        for character in serde_json::to_string(value)?.chars() {
            if character >= '\u{7f}' {
                let mut units = [0; 2];
                for unit in character.encode_utf16(&mut units) {
                    escaped.push_str(&format!("\\u{unit:04x}"));
                }
            } else {
                escaped.push(character);
            }
        }
        Ok(escaped)
    }
    let mut mapping = Vec::new();
    for (role, row) in people {
        let fields = keys
            .iter()
            .map(|key| quote(row.get_str(key)?))
            .collect::<Result<Vec<_>>>()?;
        mapping.push(format!("{}: [{}]", quote(role)?, fields.join(", ")));
    }
    Ok(format!(
        "{:x}",
        Sha256::digest(format!("{{{}}}", mapping.join(", ")))
    ))
}

pub(crate) fn context_document(context: &Context) -> Document {
    doc! { "ip": &context.ip, "region": &context.region, "device": &context.device }
}

pub(crate) fn label(
    request: &str,
    kind: &str,
    subject: &str,
    label: &str,
    run: &str,
    scenario: &str,
    scope: &str,
) -> Result<Document> {
    Ok(Label {
        request_id: request.into(),
        subject_type: kind.into(),
        subject_id: subject.into(),
        label: label.into(),
        run_id: run.into(),
        scenario: Some(scenario.into()),
        scenario_instance_id: Some(format!("{run}:{scope}")),
    }
    .to_document()?)
}

pub(crate) struct Operations<'a> {
    pub journal: &'a RecoveryJournal,
    pub records: Document,
}

pub(crate) struct Dispatch {
    pub request_id: String,
    pub context: Context,
    pub payload: Document,
}

impl Operations<'_> {
    pub fn record(&self, name: &str) -> Result<&Document> {
        Ok(self.records.get_document(name)?)
    }

    pub fn state(&self, name: &str) -> Option<&str> {
        self.records.get_document(name).ok()?.get_str("state").ok()
    }

    pub async fn prepare(&mut self, name: &str, record: Document) -> Result<()> {
        self.journal.prepare(name, record.clone()).await?;
        self.records.insert(name, record);
        Ok(())
    }

    pub async fn dispatch(&mut self, name: &str, old: &str) -> Result<Dispatch> {
        let op = self.record(name)?;
        let request_id = op.get_str("request_id")?.to_owned();
        let raw = op.get_document("context")?;
        let context = Context::new(
            raw.get_str("ip")?,
            raw.get_str("region")?,
            raw.get_str("device")?,
        );
        let payload = op.get_document("payload")?.clone();
        let labels = op
            .get_array("labels")?
            .iter()
            .map(|row| row.as_document().cloned().context("invalid journal label"))
            .collect::<Result<Vec<_>>>()?;
        self.journal.ensure_labels(&request_id, &labels).await?;
        self.transition(name, old, "unconfirmed").await?;
        Ok(Dispatch {
            request_id,
            context,
            payload,
        })
    }

    pub async fn transition(&mut self, name: &str, old: &str, new: &str) -> Result<()> {
        self.journal.transition(name, old, new).await?;
        self.records.get_document_mut(name)?.insert("state", new);
        Ok(())
    }

    pub fn requests(&self) -> Result<Document> {
        self.records
            .keys()
            .map(|name| {
                Ok((
                    name.clone(),
                    Bson::from(self.record(name)?.get_str("request_id")?),
                ))
            })
            .collect()
    }
}

impl Dispatch {
    pub async fn transfer(&self, bank: &BankClient, token: &str) -> Result<bool> {
        let payload = &self.payload;
        let (status, body) = bank
            .transfer(
                &self.request_id,
                token,
                &self.context,
                payload.get_str("fintech_use_num")?,
                payload.get_str("to_account")?,
                payload.get_str("to_name")?,
                number(payload, "amount")?,
                Some(payload.get_str("memo")?),
                Some(payload.get_str("tran_dtime")?),
                Some(payload.get_str("bank_code")?),
                Some(payload.get_str("transaction_key")?),
            )
            .await?;
        Ok(status == 200 && body["rsp_code"] == "A0000" && body["bank_rsp_code"] == "000")
    }
}

pub(crate) fn number(document: &Document, key: &str) -> Result<i64> {
    Ok(document
        .get_i64(key)
        .or_else(|_| document.get_i32(key).map(i64::from))?)
}
