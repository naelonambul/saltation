use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use mongodb::bson::{doc, to_document};
use serde::Serialize;
use serde_json::{Value, json};

use crate::shared::{
    bank::{BankClient, BankError, new_ulid},
    persona::home_context,
    random::PythonRandom,
    truth::{Label, TruthStore},
};

const AMOUNTS: [i64; 7] = [5_000, 10_000, 12_000, 20_000, 30_000, 50_000, 100_000];
const MEMOS: [&str; 6] = ["", "점심", "회비", "선물", "용돈", "더치페이"];

#[derive(Default, Serialize)]
struct Stats {
    logins: u64,
    transfers_done: u64,
    transfers_rejected: u64,
    errors: u64,
    paused_seconds: f64,
    statuses: BTreeMap<String, u64>,
}

impl Stats {
    fn record_status(&mut self, status: u16) {
        *self.statuses.entry(status.to_string()).or_default() += 1;
    }
}

fn label(rid: &str, subject_type: &str, subject_id: &str, run_id: &str) -> Label {
    Label {
        request_id: rid.to_owned(),
        subject_type: subject_type.to_owned(),
        subject_id: subject_id.to_owned(),
        label: "normal".to_owned(),
        run_id: run_id.to_owned(),
        scenario: None,
        scenario_instance_id: None,
    }
}

async fn backpressure(bank: &BankClient, stats: &mut Stats) -> Result<()> {
    if bank.outbox_backlog().await? > 50_000 {
        let started = Instant::now();
        while bank.outbox_backlog().await? > 10_000 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        stats.paused_seconds += started.elapsed().as_secs_f64();
    }
    Ok(())
}

pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    seed: i64,
    minutes: f64,
    rate: f64,
) -> Result<Value> {
    let run_id = new_ulid();
    truth.start_run(&run_id, doc! {
        "kind": "normal", "seed": seed, "minutes": minutes, "rate": rate, "amplification": 1,
    }).await?;
    let roster = truth.load_roster().await?;
    ensure!(roster.len() >= 2, "seed at least two customers first");
    ensure!(rate != 0.0, "float division by zero");

    let started = Instant::now();
    let interval = (1.0 / rate).max(0.0);
    let mut rng = PythonRandom::seeded_int(seed.into());
    let mut tokens = HashMap::new();
    let mut stats = Stats::default();
    let mut iteration = 0_u64;

    while started.elapsed().as_secs_f64() < minutes * 60.0 {
        let tick = Instant::now();
        if iteration.is_multiple_of(100) {
            backpressure(bank, &mut stats).await?;
        }
        let picks = rng.sample_indices(roster.len(), 2);
        let sender = &roster[picks[0]];
        let receiver = &roster[picks[1]];
        let amount = AMOUNTS[rng.randbelow(AMOUNTS.len())];
        let memo = MEMOS[rng.randbelow(MEMOS.len())];
        let customer = sender.get_str("customer_no")?;
        let context = home_context(customer);
        let response = async {
            let token = match tokens.get(customer) {
                Some(token) => token,
                None => {
                    let rid = new_ulid();
                    truth
                        .label(&[label(&rid, "customer", customer, &run_id)])
                        .await?;
                    let token = bank
                        .login(
                            &rid,
                            sender.get_str("phone")?,
                            sender.get_str("password")?,
                            &context,
                        )
                        .await?;
                    stats.logins += 1;
                    tokens.entry(customer).or_insert(token)
                }
            };
            let rid = new_ulid();
            let receiver_account = receiver.get_str("account_no")?;
            truth
                .label(&[
                    label(&rid, "account", sender.get_str("account_no")?, &run_id),
                    label(&rid, "account", receiver_account, &run_id),
                ])
                .await?;
            let (status, _) = bank
                .transfer(
                    &rid,
                    token,
                    &context,
                    sender.get_str("fintech_use_num")?,
                    receiver_account,
                    receiver.get_str("name")?,
                    amount,
                    Some(memo),
                    None,
                    None,
                    None,
                )
                .await?;
            Ok::<_, anyhow::Error>(status)
        }
        .await;

        match response {
            Ok(status) => {
                stats.record_status(status);
                if status == 200 {
                    stats.transfers_done += 1;
                } else {
                    stats.transfers_rejected += 1;
                }
            }
            Err(error) => {
                let Some(status) = error
                    .downcast_ref::<BankError>()
                    .and_then(BankError::status)
                else {
                    return Err(error);
                };
                stats.errors += 1;
                stats.record_status(status);
                if status == 401 {
                    tokens.remove(customer);
                }
            }
        }
        iteration += 1;
        let remaining = interval - tick.elapsed().as_secs_f64();
        if remaining > 0.0 {
            tokio::time::sleep(Duration::try_from_secs_f64(remaining)?).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
    truth.finish_run(&run_id, to_document(&stats)?).await?;
    let mut manifest = serde_json::to_value(stats)?;
    manifest["run_id"] = json!(run_id);
    Ok(manifest)
}
