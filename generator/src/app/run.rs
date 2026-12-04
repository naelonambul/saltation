use std::collections::BTreeMap;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use mongodb::bson::from_document;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::features::{atm, bc, behavior, cards, normal, seeding, stage6};
use crate::shared::{
    bank::BankClient,
    planning::{ScheduleConfig, lifecycle_fixture_pacing},
    truth::TruthStore,
};

use super::{
    cli::{Cli, Clock, Command, LiveAt, Stage6},
    settings::Settings,
};

pub async fn main() -> ExitCode {
    match run(Cli::from_args().command).await {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<Value> {
    let settings = Settings::from_env(&command)?;
    let bank = BankClient::new(&settings.bank_url);
    bank.preflight()
        .await
        .context("bank simulator preflight failed")?;
    let seed_value = settings.seed;
    let truth = match settings.truth_uri {
        Some(uri) => {
            let store = TruthStore::new(&uri).await?;
            if !matches!(command, Command::AtmSmoke) {
                store.setup().await?;
            }
            Some(store)
        }
        None => None,
    };
    let outcome = run_command(command, &bank, truth.as_ref(), seed_value).await;
    if let Some(store) = truth {
        store.close().await;
    }
    outcome
}

async fn run_command(
    command: Command,
    bank: &BankClient,
    truth: Option<&TruthStore>,
    seed_value: i64,
) -> Result<Value> {
    let store = || truth.context("truth store configuration is required");
    match command {
        Command::Seed { customers, start } => {
            let seeded = seeding::seed(bank, store()?, seed_value, customers, start).await?;
            Ok(json!({"seeded": seeded}))
        }
        Command::RunNormal { minutes, rate } => {
            normal::run(bank, store()?, seed_value, minutes, rate).await
        }
        Command::SeedParties { counterparties } => Ok(serde_json::to_value(
            seeding::seed_parties(bank, seed_value, counterparties).await?,
        )?),
        Command::SeedTerminals => {
            Ok(json!({"atm_terminals": seeding::seed_terminals(bank).await?}))
        }
        Command::SeedCardFixture => {
            seeding::seed_card_fixture(bank, store()?, seed_value).await?;
            Ok(json!({"seeded": 4}))
        }
        Command::SeedBehaviorFixture => {
            behavior::seed_fixture(bank, store()?, seed_value).await?;
            Ok(json!({"seeded": true}))
        }
        Command::AtmSmoke => atm::smoke(bank, store()?).await,
        Command::GeneratorMydata {
            run_id,
            normal_count,
            fraud_cycles,
            recover_exited_owner,
        } => {
            crate::features::mydata::run_with_recovery(
                bank,
                store()?,
                &run_id,
                normal_count,
                fraud_cycles,
                None,
                recover_exited_owner.as_deref(),
            )
            .await
        }
        Command::GeneratorBc {
            run_id,
            sender_account,
            receiver_account,
            transfer_amount,
            withdraw_amount,
            recover_exited_owner,
        } => Ok(from_document(
            bc::run(
                bank,
                store()?,
                &run_id,
                &sender_account,
                &receiver_account,
                transfer_amount,
                withdraw_amount,
                None,
                recover_exited_owner.as_deref(),
            )
            .await?,
        )?),
        Command::GeneratorCards(options) => Ok(from_document(
            cards::run(
                bank,
                store()?,
                &options.run_id,
                seed_value,
                options.date,
                options.recover_exited_owner.as_deref(),
            )
            .await?,
        )?),
        Command::GeneratorBehavior(options) => Ok(from_document(
            behavior::run(
                bank,
                store()?,
                &options.run_id,
                seed_value,
                options.date,
                options.recover_exited_owner.as_deref(),
            )
            .await?,
        )?),
        Command::RunBackfill(options) => {
            drive(bank, store()?, seed_value, options, stage6::Phase::Backfill).await
        }
        Command::RunLive(options) => {
            drive(bank, store()?, seed_value, options, stage6::Phase::Live).await
        }
        Command::RunBackfillLive(options) => {
            drive(
                bank,
                store()?,
                seed_value,
                options,
                stage6::Phase::BackfillLive,
            )
            .await
        }
        Command::Clock { clock_command } => Ok(match clock_command {
            Clock::Show => bank.clock().await?,
            Clock::Set { business_time } => bank.clock_set(&business_time).await?,
            Clock::Advance { seconds } => bank.clock_advance(seconds).await?,
            Clock::Live => bank.go_live().await?,
        }),
    }
}

fn quotas(value: Option<BTreeMap<String, u64>>) -> Result<Option<BTreeMap<String, usize>>> {
    value
        .map(|entries| {
            entries
                .into_iter()
                .map(|(kind, count)| Ok((kind, usize::try_from(count)?)))
                .collect()
        })
        .transpose()
}

async fn drive(
    bank: &BankClient,
    truth: &TruthStore,
    seed: i64,
    options: Stage6,
    phase: stage6::Phase,
) -> Result<Value> {
    let live_at = match options.live_at {
        Some(LiveAt::Zoned(at)) => Some(at),
        Some(LiveAt::Local(_)) => bail!("--live-at requires an explicit timezone"),
        None => None,
    };
    if lifecycle_fixture_pacing() {
        ensure!(
            options.run_id.starts_with("stage6-ci-")
                && options.start == 73_000_000
                && options.customers == 40
                && options.days == 7
                && options.live_seconds == 150,
            "fixture pacing requires the reserved Stage 6 lifecycle workload"
        );
    }
    let config = ScheduleConfig {
        population: usize::try_from(options.customers).context("invalid population")?,
        amplification: usize::try_from(options.amplification).context("invalid amplification")?,
        annual: quotas(options.annual_quotas)?,
        live: quotas(options.live_quotas)?,
        normal: options.normal,
    };
    let run = stage6::RunConfig {
        first: options.first,
        days: usize::try_from(options.days).context("invalid backfill days")?,
        live_at,
        live_seconds: options.live_seconds,
        workers: usize::try_from(options.workers).context("invalid worker count")?,
        bucket_seconds: options.bucket_seconds,
        start: usize::try_from(options.start).context("invalid customer range")?,
    };
    let (stop, stopped) = watch::channel(false);
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let signal = tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
        stop.send_replace(true);
    });
    let result = stage6::run(
        bank,
        truth,
        &options.run_id,
        seed,
        &config,
        &run,
        phase,
        stopped,
        options.resume,
        options.recover_exited_owner.as_deref(),
    )
    .await;
    signal.abort();
    result
}
