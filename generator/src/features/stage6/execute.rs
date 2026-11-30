use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context as _, Result, bail, ensure};
use chrono::{SecondsFormat, TimeDelta, Timelike};
use futures_util::future::join_all;
use mongodb::bson::{Bson, Document, doc, to_document};
use serde_json::Value;

use crate::shared::{
    bank::{BankClient, BankError, Context, atm_idempotency_key, bank_tran_id, new_ulid},
    persona::home_context,
    planning::{Episode, Instant, Step},
    seed::{TerminalSeed, make_terminals},
    truth::{Label, RecoveryError, RecoveryJournal, Stage6Journal, TruthStore},
};

mod send;

type Item = (Episode, Step, Instant);
type Prepared = BTreeMap<(String, String), Document>;

#[derive(Default)]
struct Credentials {
    people: HashMap<String, Document>,
    customer_tokens: HashMap<String, (String, Instant, Context)>,
    atm_tokens: HashMap<String, (String, Instant)>,
    sms_codes: HashMap<String, String>,
}

struct NetworkCredential {
    token: String,
    started: Instant,
    record: Document,
}

pub(super) struct Stage6Executor<'a> {
    bank: &'a BankClient,
    truth: &'a TruthStore,
    journal: &'a Stage6Journal,
    profiles: BTreeMap<String, String>,
    home_contexts: HashMap<String, Context>,
    labels: RecoveryJournal,
    credentials: Mutex<Credentials>,
    network: tokio::sync::Mutex<HashMap<String, NetworkCredential>>,
    terminals: Vec<TerminalSeed>,
    owns_backfill_clock: AtomicBool,
}

impl<'a> Stage6Executor<'a> {
    pub(super) fn new(
        bank: &'a BankClient,
        truth: &'a TruthStore,
        journal: &'a Stage6Journal,
        people: BTreeMap<String, Document>,
        profiles: BTreeMap<String, String>,
    ) -> Self {
        let home_contexts = people
            .keys()
            .map(|id| (id.clone(), home_context(id)))
            .collect();
        Self {
            bank,
            truth,
            journal,
            profiles,
            home_contexts,
            labels: RecoveryJournal::new(truth, &journal.run_id, &journal.owner),
            credentials: Mutex::new(Credentials {
                people: people.into_iter().collect(),
                ..Credentials::default()
            }),
            network: tokio::sync::Mutex::new(HashMap::new()),
            terminals: make_terminals(),
            owns_backfill_clock: AtomicBool::new(false),
        }
    }

    fn credentials(&self) -> MutexGuard<'_, Credentials> {
        self.credentials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn person(&self, actor: &str) -> Result<Document> {
        self.credentials()
            .people
            .get(actor)
            .cloned()
            .context("actor missing from protected roster")
    }

    pub(super) async fn execute(
        &self,
        episode: &Episode,
        step: &Step,
        mut now: Instant,
    ) -> Result<()> {
        if let Some(previous) = self.journal.get_operation(&episode.id, &step.name).await? {
            let state = previous.get_str("state")?;
            if matches!(state, "succeeded" | "declined") {
                return validate_outcome(episode, step, state);
            }
            ensure!(
                state == "prepared",
                "unresolved stage 6 operation {}/{}",
                episode.id,
                step.name
            );
        }
        let product = self.product(episode, step).await?;
        let context = self.context(step);
        if is_authenticated(&step.op) && self.customer_token(&step.actor, now, &context).is_none() {
            self.refresh(episode, step, now, "login").await?;
        }
        if is_cash(&step.op) {
            now = self.cash_time(now).await?;
            if self.atm_token(&step.actor, now, 0).is_none() {
                self.refresh(episode, step, now, "atm_start").await?;
            }
        }
        if step.op == "reset_confirm" && !self.credentials().sms_codes.contains_key(&step.actor) {
            let row = self
                .truth
                .roster
                .find_one(doc! { "customer_no": &step.actor, "protected": true })
                .projection(doc! { "stage6_reset": 1 })
                .await?
                .context("confirmed SMS code is missing from protected recovery state")?;
            let saved = row.get_document("stage6_reset")?;
            ensure!(
                saved.get_str("run_id")? == self.journal.run_id
                    && saved.get_str("episode_id")? == episode.id,
                "confirmed SMS code is missing from protected recovery state"
            );
            self.credentials()
                .sms_codes
                .insert(step.actor.clone(), saved.get_str("code")?.to_owned());
        }
        self.dispatch(episode, step, now, &context, product.as_ref())
            .await
    }

    async fn refresh(
        &self,
        episode: &Episode,
        step: &Step,
        now: Instant,
        operation: &str,
    ) -> Result<()> {
        let mut sequence = 1;
        let name = loop {
            let name = format!("{}__{operation}_{sequence}", step.name);
            match self.journal.get_operation(&episode.id, &name).await? {
                None => break name,
                Some(record) => match record.get_str("state")? {
                    "prepared" => break name,
                    "succeeded" => sequence += 1,
                    _ => bail!("unresolved recovery operation {}/{name}", episode.id),
                },
            }
        };
        let mut recovery = step.clone();
        recovery.name = name;
        recovery.op = operation.to_owned();
        recovery.args.clear();
        recovery.peer = None;
        recovery.peer_label = None;
        let context = self.context(&recovery);
        Box::pin(self.dispatch(episode, &recovery, now, &context, None)).await
    }

    async fn product(&self, episode: &Episode, step: &Step) -> Result<Option<Document>> {
        if !matches!(step.op.as_str(), "term_identity" | "term_close") {
            return Ok(None);
        }
        let opened = self
            .journal
            .get_operation(&episode.id, argument(step, "open_step")?)
            .await?
            .context("term identity requires a confirmed opening by the same customer")?;
        ensure!(
            opened.get_str("state")? == "succeeded" && opened.get_str("actor")? == step.actor,
            "term identity requires a confirmed opening by the same customer"
        );
        let prior = opened.get_document("result")?;
        let payer = self.person(&step.actor)?;
        let payer_account = payer.get_str("account_no")?;
        ensure!(
            prior.get_str("payer_account_no")? == payer_account,
            "opening payer differs from the protected roster"
        );
        let mut opening = doc! {
            "opening_request_id": opened.get_str("request_id")?,
            "deposit_id": prior.get_str("deposit_id")?,
            "account_num_masked": prior.get_str("account_num_masked")?,
            "payer_account_no": payer_account,
        };
        if step.op == "term_identity" {
            return Ok(Some(opening));
        }
        let queried = self
            .journal
            .get_operation(&episode.id, argument(step, "identity_step")?)
            .await?
            .context("early close requires a verified identity for the matching opening")?;
        ensure!(
            queried.get_str("state")? == "succeeded"
                && queried.get_str("actor")? == step.actor
                && queried.get_document("dependency")? == &opening,
            "early close requires a verified identity for the matching opening"
        );
        opening.extend(send::verified_pair(
            queried.get_document("result")?,
            &opening,
        )?);
        opening.insert("lookup_request_id", queried.get_str("request_id")?);
        Ok(Some(opening))
    }

    fn terminal(&self, step: &Step) -> &TerminalSeed {
        step.args
            .get("terminal_id")
            .and_then(Value::as_str)
            .and_then(|id| {
                self.terminals
                    .iter()
                    .find(|terminal| terminal.terminal_id == id)
            })
            .unwrap_or(&self.terminals[0])
    }

    fn context(&self, step: &Step) -> Context {
        if matches!(step.op.as_str(), "card" | "inbound") {
            return network_context();
        }
        let mut base = self
            .home_contexts
            .get(&step.actor)
            .cloned()
            .unwrap_or_else(|| home_context(&step.actor));
        if step.op == "atm_start" || is_cash(&step.op) {
            base.region.clone_from(&self.terminal(step).region);
        }
        for (key, value) in &step.context {
            match key.as_str() {
                "ip" => base.ip.clone_from(value),
                "region" => base.region.clone_from(value),
                "device" => base.device.clone_from(value),
                _ => {}
            }
        }
        base
    }

    fn labels(
        &self,
        episode: &Episode,
        step: &Step,
        rid: &str,
        product: Option<&Document>,
    ) -> Result<Vec<Document>> {
        let row = self.person(&step.actor)?;
        let kind = episode.kind.as_str();
        let role = if kind.starts_with("normal") {
            "normal"
        } else {
            step.label.as_deref().unwrap_or(
                if matches!(kind, "A" | "B" | "C" | "D" | "E" | "F" | "G") {
                    kind
                } else {
                    "lookalike"
                },
            )
        };
        let subject = if matches!(
            step.op.as_str(),
            "login"
                | "bad_login"
                | "reset_request"
                | "sms"
                | "reset_confirm"
                | "payee"
                | "term_identity"
        ) {
            "customer"
        } else {
            "account"
        };
        let label = |role: &str, subject: &str, id: &str| -> Result<Document> {
            let mut instance = format!("{}:{role}", episode.id);
            if role == "B" {
                instance.push(':');
                instance.push_str(&step.actor);
            }
            Ok(Label {
                request_id: rid.to_owned(),
                subject_type: subject.to_owned(),
                subject_id: id.to_owned(),
                label: role.to_owned(),
                run_id: self.journal.run_id.clone(),
                scenario: Some(episode.kind.clone()),
                scenario_instance_id: Some(instance),
            }
            .to_document()?)
        };
        let mut labels = vec![label(role, subject, row.get_str(format!("{subject}_no"))?)?];
        if step.op == "transfer" {
            let peer = self.person(step.peer.as_deref().context("transfer peer missing")?)?;
            labels.push(label(
                step.peer_label.as_deref().unwrap_or("normal"),
                "account",
                peer.get_str("account_no")?,
            )?);
        }
        if step.op == "term_close"
            && let Some(product) = product
        {
            labels.push(label(role, "account", product.get_str("term_account_no")?)?);
        }
        Ok(labels)
    }

    fn record(
        &self,
        episode: &Episode,
        step: &Step,
        now: Instant,
        context: &Context,
        product: Option<&Document>,
    ) -> Result<Document> {
        let rid = new_ulid();
        let labels = self.labels(episode, step, &rid, product)?;
        let key = if is_cash(&step.op) || step.op == "card" {
            atm_idempotency_key()
        } else {
            bank_tran_id()
        };
        let dependency = product.map_or(Bson::Null, |value| Bson::Document(value.clone()));
        let peer = step.peer.as_deref().map_or(Bson::Null, Bson::from);
        Ok(doc! {
            "request_id": rid, "state": "prepared", "episode_kind": &episode.kind,
            "scenario_class": labels[0].get_str("label")?,
            "persona": self.profiles.get(&step.actor).map_or("unclassified", String::as_str),
            "window": &episode.window, "carry_in": episode.carry_in, "prior_to_live": episode.carry_in && step.offset < 172_800,
            "operation": &step.op, "endpoint": endpoint(&step.op)?,
            "actor": &step.actor, "peer": peer, "context": to_document(context)?,
            "args": to_document(&step.args)?, "dependency": dependency,
            "request_key": key, "business_time": timestamp(now), "labels": labels,
        })
    }

    fn validate_prepared(
        &self,
        episode: &Episode,
        step: &Step,
        context: &Context,
        product: Option<&Document>,
        record: &Document,
    ) -> Result<()> {
        let dependency = product.map_or(Bson::Null, |value| Bson::Document(value.clone()));
        let rid = record.get_str("request_id")?;
        ensure!(
            record.get_str("state")? == "prepared"
                && record.get_document("context")? == &to_document(context)?
                && record.get_document("args")? == &to_document(&step.args)?
                && record.get("dependency").unwrap_or(&Bson::Null) == &dependency
                && record_labels(record)? == self.labels(episode, step, rid, product)?,
            "prepared operation changed for {}/{}",
            episode.id,
            step.name
        );
        Ok(())
    }

    async fn dispatch(
        &self,
        episode: &Episode,
        step: &Step,
        mut now: Instant,
        context: &Context,
        product: Option<&Document>,
    ) -> Result<()> {
        let mut record = match self.journal.get_operation(&episode.id, &step.name).await? {
            Some(record) => record,
            None => {
                self.journal
                    .prepare(
                        &episode.id,
                        &step.name,
                        self.record(episode, step, now, context, product)?,
                    )
                    .await?
            }
        };
        self.validate_prepared(episode, step, context, product, &record)?;
        let effective = parse_instant(record.get_str("business_time")?)?;
        if effective != now
            && matches!(
                step.op.as_str(),
                "transfer" | "term_open" | "term_close" | "inbound" | "balance"
            )
        {
            let observed = self.bank.clock().await?;
            let actual = parse_instant(value_str(&observed, "business_time")?)?;
            ensure!(
                observed["mode"] == "LIVE"
                    && episode.window == "live"
                    && actual.date_naive() == effective.date_naive(),
                "prepared operation business time changed for {}/{}",
                episode.id,
                step.name
            );
            let stamp = timestamp(actual);
            self.journal
                .retime(
                    &episode.id,
                    &step.name,
                    record.get_str("request_id")?,
                    &stamp,
                )
                .await?;
            record.insert("business_time", stamp);
        }
        self.labels
            .ensure_labels(record.get_str("request_id")?, &record_labels(&record)?)
            .await?;
        if is_cash(&step.op) {
            now = self.cash_time(now).await?;
            if self.atm_token(&step.actor, now, 2).is_none() {
                self.refresh(episode, step, now, "atm_start").await?;
                now = self.cash_time(now).await?;
                ensure!(
                    self.atm_token(&step.actor, now, 2).is_some(),
                    "fresh ATM session expired before dispatch"
                );
            }
        }
        self.journal
            .transition(&episode.id, &step.name, "prepared", "unconfirmed", None)
            .await?;
        let result = match self
            .send(episode, step, now, context, &record, product)
            .await
        {
            Ok(result) => result,
            Err(error) => return Err(self.send_error(episode, step, error).await?),
        };
        let terminal = terminal_state(&result);
        self.journal
            .transition(
                &episode.id,
                &step.name,
                "unconfirmed",
                terminal,
                Some(result),
            )
            .await?;
        validate_outcome(episode, step, terminal)
    }

    pub(super) async fn prepare_chunk(&self, items: &[Item]) -> Result<Prepared> {
        let batch = items
            .iter()
            .map(|(episode, step, at)| {
                Ok((
                    episode.id.clone(),
                    step.name.clone(),
                    self.record(episode, step, *at, &self.context(step), None)?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let prepared = self.journal.prepare_batch(&batch).await?;
        let mut labels = BTreeMap::new();
        for row in prepared.values() {
            if row.get_str("state")? == "prepared" {
                labels.insert(row.get_str("request_id")?.to_owned(), record_labels(row)?);
            }
        }
        self.labels.ensure_labels_batch(&labels).await?;
        Ok(prepared)
    }

    pub(super) async fn execute_wave(&self, items: &[Item], prepared: &Prepared) -> Result<()> {
        let mut dispatch = Vec::new();
        let mut rows = Vec::new();
        for (episode, step, now) in items {
            let key = (episode.id.clone(), step.name.clone());
            let record = prepared
                .get(&key)
                .context("prepared operation missing from wave")?;
            if matches!(record.get_str("state")?, "succeeded" | "declined") {
                continue;
            }
            let context = self.context(step);
            self.validate_prepared(episode, step, &context, None, record)?;
            if is_authenticated(&step.op)
                && self.customer_token(&step.actor, *now, &context).is_none()
            {
                self.refresh(episode, step, *now, "login").await?;
            }
            if is_cash(&step.op) && self.atm_token(&step.actor, *now, 2).is_none() {
                self.refresh(episode, step, *now, "atm_start").await?;
                ensure!(
                    self.atm_token(&step.actor, *now, 2).is_some(),
                    "fresh ATM session expired before dispatch"
                );
            }
            dispatch.push((episode, step, *now, context, record));
            rows.push(record.clone());
        }
        if rows.is_empty() {
            return Ok(());
        }
        self.journal.mark_unconfirmed_wave(&rows).await?;
        let outcomes = {
            let owned = self.owns_backfill_clock.swap(true, Ordering::Relaxed);
            let guard = ClockOwnership {
                flag: &self.owns_backfill_clock,
                previous: owned,
            };
            let results = join_all(dispatch.iter().map(|(episode, step, at, context, record)| {
                self.send(episode, step, *at, context, record, None)
            }))
            .await;
            drop(guard);
            results
        };
        let mut confirmed = Vec::new();
        let mut first_error = None;
        for ((episode, step, _, _, _), outcome) in dispatch.into_iter().zip(outcomes) {
            match outcome {
                Ok(result) => confirmed.push((
                    episode.id.clone(),
                    step.name.clone(),
                    terminal_state(&result).to_owned(),
                    result,
                )),
                Err(error) => {
                    let error = match self.send_error(episode, step, error).await {
                        Ok(error) | Err(error) => error,
                    };
                    first_error.get_or_insert(error);
                }
            }
        }
        if !confirmed.is_empty() {
            self.journal.complete_wave(&confirmed).await?;
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        Ok(())
    }

    async fn send_error(
        &self,
        episode: &Episode,
        step: &Step,
        error: anyhow::Error,
    ) -> Result<anyhow::Error> {
        if error
            .downcast_ref::<BankError>()
            .is_some_and(BankError::maintenance_rejected)
        {
            self.journal
                .retry_after_maintenance(&episode.id, &step.name)
                .await?;
            return Ok(blocked(format!(
                "bank maintenance deferred {}/{}; resume after settlement",
                episode.id, step.name
            )));
        }
        Ok(unconfirmed(error, episode, step))
    }

    async fn cash_time(&self, expected: Instant) -> Result<Instant> {
        if self.owns_backfill_clock.load(Ordering::Relaxed) {
            return Ok(expected);
        }
        let observed = self.bank.clock().await?;
        let actual = parse_instant(value_str(&observed, "business_time")?)?;
        ensure!(
            observed["mode"] != "BACKFILL" || actual == expected,
            "bank clock changed before ATM dispatch"
        );
        ensure!(
            observed["mode"] != "LIVE" || actual.date_naive() == expected.date_naive(),
            "ATM operation passed its business date before dispatch"
        );
        Ok(actual)
    }

    fn customer_token(&self, actor: &str, now: Instant, context: &Context) -> Option<String> {
        self.credentials()
            .customer_tokens
            .get(actor)
            .filter(|(_, started, existing)| {
                within(now, *started, TimeDelta::minutes(30)) && existing == context
            })
            .map(|(token, _, _)| token.clone())
    }

    fn atm_token(&self, actor: &str, now: Instant, margin: i64) -> Option<String> {
        self.credentials()
            .atm_tokens
            .get(actor)
            .filter(|(_, started)| within(now, *started, TimeDelta::seconds(180 - margin)))
            .map(|(token, _)| token.clone())
    }
}

struct ClockOwnership<'a> {
    flag: &'a AtomicBool,
    previous: bool,
}

impl Drop for ClockOwnership<'_> {
    fn drop(&mut self) {
        self.flag.store(self.previous, Ordering::Relaxed);
    }
}

fn within(now: Instant, started: Instant, duration: TimeDelta) -> bool {
    let elapsed = now - started;
    TimeDelta::zero() <= elapsed && elapsed < duration
}

fn parse_instant(value: &str) -> Result<Instant> {
    Ok(Instant::parse_from_rfc3339(value)?)
}

fn timestamp(now: Instant) -> String {
    now.to_rfc3339_opts(
        if now.nanosecond() / 1000 == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        false,
    )
}

fn value_str<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value[name]
        .as_str()
        .with_context(|| format!("missing {name}"))
}

fn argument<'a>(step: &'a Step, name: &str) -> Result<&'a str> {
    step.args
        .get(name)
        .and_then(Value::as_str)
        .with_context(|| format!("missing {name}"))
}

fn record_labels(record: &Document) -> Result<Vec<Document>> {
    record
        .get_array("labels")?
        .iter()
        .map(|label| {
            label
                .as_document()
                .cloned()
                .context("invalid prepared label")
        })
        .collect()
}

fn validate_outcome(episode: &Episode, step: &Step, terminal: &str) -> Result<()> {
    let expected = step
        .args
        .get("expect_declined")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if expected && terminal != "declined" {
        return Err(blocked(format!(
            "expected declined outcome for {}/{}",
            episode.id, step.name
        )));
    }
    if !expected && terminal == "declined" && !episode.kind.starts_with("normal_") {
        return Err(blocked(format!(
            "required operation declined for {}/{}",
            episode.id, step.name
        )));
    }
    Ok(())
}

fn blocked(message: impl Into<String>) -> anyhow::Error {
    RecoveryError::Conflict(message.into()).into()
}

fn unconfirmed(error: anyhow::Error, episode: &Episode, step: &Step) -> anyhow::Error {
    if error.is::<mongodb::error::Error>() || error.is::<RecoveryError>() {
        return error;
    }
    blocked(format!(
        "unconfirmed outcome for {}/{}",
        episode.id, step.name
    ))
}

fn terminal_state(result: &Document) -> &'static str {
    if result.get_str("decision").ok() == Some("rejected") {
        "declined"
    } else {
        "succeeded"
    }
}

fn is_authenticated(operation: &str) -> bool {
    matches!(
        operation,
        "payee" | "transfer" | "balance" | "term_open" | "term_close" | "term_identity"
    )
}

fn is_cash(operation: &str) -> bool {
    matches!(operation, "atm_withdraw" | "atm_deposit")
}

fn network_context() -> Context {
    Context::new("192.0.2.10", "KR-11", "network-client")
}

fn endpoint(operation: &str) -> Result<&'static str> {
    Ok(match operation {
        "login" | "bad_login" => "/v2.0/ext/auth/login",
        "reset_request" => "/v2.0/ext/auth/password_reset/request",
        "sms" => "/internal/v1/sms/{phone}",
        "reset_confirm" => "/v2.0/ext/auth/password_reset/confirm",
        "payee" => "/v2.0/ext/payees",
        "transfer" => "/v2.0/transfer/withdraw/fin_num",
        "balance" => "/v2.0/account/balance/fin_num",
        "term_identity" => "/internal/v1/deposits/{product}/identity",
        "term_open" => "/v2.0/ext/deposits",
        "term_close" => "/v2.0/ext/deposits/{product}/close",
        "inbound" => "/v2.0/transfer/deposit/fin_num",
        "atm_start" => "/atm/v1/session",
        "atm_withdraw" => "/atm/v1/cash/withdraw",
        "atm_deposit" => "/atm/v1/cash/deposit",
        "card" => "/card/v1/authorize",
        _ => bail!("unknown stage 6 operation"),
    })
}
