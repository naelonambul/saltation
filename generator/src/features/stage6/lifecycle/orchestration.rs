use anyhow::{Result, ensure};
use futures_util::TryStreamExt;
use futures_util::future::join_all;
use mongodb::bson::{doc, from_document, to_document};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::shared::bank::{BankClient, new_ulid};
use crate::shared::planning::{
    Due, Episode, Instant, KST, ScheduleConfig, Step, Wave, planned_counts, steps,
};
use crate::shared::seed::{WorldSeedOptions, seed_world, validate_world_identity};
use crate::shared::truth::{RecoveryError, Stage6Journal, TruthStore};

use super::super::execute::Stage6Executor;
use super::clock::{BackfillClock, Stop};
use super::manifest::{People, account, scenario_kind, scenario_outcomes, summary};
use super::timing::{
    LiveAdmission, checked_live_time, checkpoint_date, checkpoint_time, conflict, enabled,
    is_normal, iso, live_admission, live_end, midnight, partition_waves, validate_run,
};
use super::workload::{DayWaves, Workload};
use super::{Phase, RunConfig};

#[expect(
    clippy::too_many_arguments,
    reason = "preserve the Stage 6 CLI entry point"
)]
pub async fn run(
    bank: &BankClient,
    truth: &TruthStore,
    run_id: &str,
    seed: impl Into<i128>,
    config: &ScheduleConfig,
    run: &RunConfig,
    phase: Phase,
    stop: watch::Receiver<bool>,
    resume: bool,
    exited_owner: Option<&str>,
) -> Result<Value> {
    ensure!(
        phase == Phase::Backfill || run.live_at.is_some(),
        "live cutover requires --live-at"
    );
    ensure!(
        phase != Phase::Live || resume,
        "run-live requires --resume with its matching backfill checkpoint"
    );
    ensure!(
        exited_owner.is_none() || resume,
        "exited owner recovery requires --resume"
    );
    validate_run(run)?;
    let run = RunConfig {
        live_at: run.live_at.map(|at| at.with_timezone(&KST)),
        ..run.clone()
    };
    if let Some(at) = run.live_at {
        live_end(at, run.live_seconds)?;
    }
    let seed = i64::try_from(seed.into())?;
    let workload = Workload::build(config, &run, seed)?;
    let start = i64::try_from(run.start)?;
    let revision = std::env::var("SALTATION_CODE_REVISION").unwrap_or_default();
    let revision = revision.trim();
    if revision.len() > 80
        || !revision
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/@+-".contains(&byte))
    {
        return Err(conflict("invalid SALTATION_CODE_REVISION format").into());
    }
    let provenance = (!revision.is_empty()).then(|| doc! {"code_revision": revision});
    let journal = Stage6Journal::new(truth, run_id, new_ulid())?;
    let claimed = journal
        .claim(to_document(&workload.inputs)?, exited_owner, provenance)
        .await?;
    let result: Result<Value> = async {
        if claimed.get_bool("completed").unwrap_or(false) {
            return Ok(from_document(claimed.get_document("summary")?.clone())?);
        }
        let progress = match claimed.get("progress") {
            None => json!({}),
            Some(value) => from_document(value.as_document().ok_or_else(|| conflict("recorded progress is malformed"))?.clone())?,
        };
        let mut clock = BackfillClock::new(bank, &journal, progress);
        let mut people = People::new();
        let result: Result<Value> = async {
            if clock.progress != json!({}) && !resume {
                return Err(conflict("run already exists, use --resume").into());
            }
            if journal.unresolved().await? {
                return Err(conflict("run has unconfirmed operations and needs reconciliation").into());
            }
            if clock.progress["seed_state"] == "unconfirmed" {
                return Err(conflict("world seeding was interrupted and requires inspection").into());
            }
            if phase == Phase::Live && !enabled(&clock.progress, "backfill_finished") {
                return Err(conflict("live requires completed preparation from its matching backfill").into());
            }
            let fresh = clock.progress["seed_state"].is_null();
            if fresh {
                if bank.clock().await?["mode"] != "BACKFILL" {
                    return Err(conflict("new workload requires a dedicated BACKFILL bank").into());
                }
                clock.save(json!({"seed_state": "unconfirmed"})).await?;
                seed_world(bank, truth, &WorldSeedOptions {
                    seed,
                    population: config.population,
                    start,
                    dormant: &workload.schedule.dormant.iter().cloned().collect(),
                    preparation_at: workload.preparation,
                    first_at: workload.first,
                    analysts: &[],
                    run_id: Some(run_id),
                }).await?;
                if clock.backfill_time().await? != workload.first {
                    return Err(conflict("seeded bank clock does not match the first workload date").into());
                }
            }
            let (roster, digest) = protected_people(truth, &workload.numbers).await?;
            people = roster;
            if fresh {
                clock.save(json!({
                    "seed_state": "seeded", "roster_digest": digest,
                    "current": iso(workload.first), "intended": null, "paused": false, "backfill_day": run.first,
                })).await?;
            } else if clock.progress["roster_digest"] != digest {
                return Err(conflict("protected roster identities changed since provisioning").into());
            }
            clock.save(json!({"status": "running"})).await?;
            let executor = Stage6Executor::new(bank, truth, &journal, people.clone(), workload.schedule.profiles.iter().cloned().collect());
            let status = drive(&workload, phase, &mut clock, &executor, &journal, &people, &mut Stop(stop)).await?;
            let totals: Value = from_document(journal.totals().await?)?;
            if status == "completed" && totals["credit"] != json!(planned_counts(&workload.schedule, run.live_at.is_some())) {
                return Err(conflict("credited scenario counts differ from the scheduled quotas").into());
            }
            clock.save(json!({"status": status})).await?;
            let summary = summary(&workload, &journal, &people, status, &clock.progress, totals).await?;
            if status == "completed" {
                journal.finish(to_document(&summary)?).await?;
            }
            Ok(summary)
        }.await;
        if let Err(error) = &result {
            let status = if matches!(error.downcast_ref::<RecoveryError>(), Some(RecoveryError::Conflict(_))) { "blocked" } else { "failed" };
            let _ = async {
                let totals: Value = from_document(journal.totals().await?)?;
                let scenarios = scenario_outcomes(&workload.schedule, &journal, &people).await?;
                clock.save(json!({"status": status, "operation_counts": totals, "scenario_counts": scenarios})).await
            }.await;
        }
        result
    }.await;
    let released = journal.release().await;
    let result = result?;
    released?;
    Ok(result)
}

async fn protected_people(truth: &TruthStore, numbers: &[String]) -> Result<(People, String)> {
    let rows = truth
        .roster
        .find(doc! {"customer_no": {"$in": numbers}, "protected": true})
        .await?;
    let rows: Vec<_> = rows.try_collect().await?;
    let digest = validate_world_identity(numbers, &rows, None)
        .map_err(|error| conflict(error.to_string()))?;
    let people = rows
        .into_iter()
        .map(|row| Ok((row.get_str("customer_no")?.to_owned(), row)))
        .collect::<Result<People>>()?;
    Ok((people, digest))
}

struct Driver<'a, 'b> {
    executor: &'a Stage6Executor<'b>,
    journal: &'a Stage6Journal,
    people: &'a People,
}

async fn drive(
    workload: &Workload<'_>,
    phase: Phase,
    clock: &mut BackfillClock<'_>,
    executor: &Stage6Executor<'_>,
    journal: &Stage6Journal,
    people: &People,
    stop: &mut Stop,
) -> Result<&'static str> {
    let driver = Driver {
        executor,
        journal,
        people,
    };
    if !enabled(&clock.progress, "backfill_finished") {
        let mut day = checkpoint_date(&clock.progress, "backfill_day")?;
        while midnight(day) < workload.backfill_end {
            let waves = DayWaves::new(workload, &clock.progress, day, None)?;
            if !driver.run_day(waves, clock, stop, None).await? {
                return Ok("stopped");
            }
            let next = day
                .succ_opt()
                .ok_or_else(|| conflict("backfill day is out of range"))?;
            let boundary = midnight(next).min(workload.backfill_end);
            if !clock.gate(stop).await? {
                return Ok("stopped");
            }
            clock.move_clock(boundary).await?;
            clock.save(json!({"backfill_day": next, "wave_date": null, "wave_offset": 0, "wave_day_digest": null})).await?;
            if let Some(prune) = day
                .checked_sub_days(chrono::Days::new(7))
                .filter(|day| *day >= workload.run.first)
            {
                journal
                    .prune_completed_normal_day(&prune.to_string())
                    .await?;
            }
            day = next;
        }
        clock.save(json!({"backfill_finished": true})).await?;
    }
    if phase == Phase::Backfill {
        return Ok(if !clock.drain(stop).await? {
            "stopped"
        } else if workload.run.live_at.is_some() {
            "backfill_ready"
        } else {
            "completed"
        });
    }

    let planned = workload
        .run
        .live_at
        .expect("a live phase has a planned start");
    let resuming = clock.progress.get("live_started").is_some();
    if !resuming && !clock.begin_live(planned, stop).await? {
        return Ok("stopped");
    }
    let started = checkpoint_time(&clock.progress, "live_started")?;
    let end = live_end(started, workload.run.live_seconds)?;
    let planned_end = live_end(planned, workload.run.live_seconds)?;
    let mut day = if clock.progress.get("live_day").is_some() {
        checkpoint_date(&clock.progress, "live_day")?
    } else {
        planned.date_naive()
    };
    let mut resumed_waves = None;
    if resuming {
        if clock.progress["wave_date"] == format!("live:{day}") {
            resumed_waves = Some(DayWaves::new(workload, &clock.progress, day, Some(end))?);
        }
        clock.begin_live(planned, stop).await?;
    }
    clock.save(json!({"live_end": iso(end)})).await?;
    while midnight(day) < planned_end.max(end) {
        let waves = match resumed_waves.take() {
            Some(waves) => waves,
            None => DayWaves::new(workload, &clock.progress, day, Some(end))?,
        };
        if !driver
            .run_day(waves, clock, stop, Some((started, end)))
            .await?
        {
            return Ok("stopped");
        }
        day = day
            .succ_opt()
            .ok_or_else(|| conflict("live day is out of range"))?;
        clock.save(json!({"live_day": day, "wave_date": null, "wave_offset": 0, "wave_day_digest": null})).await?;
    }
    loop {
        let now = checked_live_time(&clock.bank.clock().await?, started)?;
        if now >= end {
            break;
        }
        if !stop.wait_until(end, now).await {
            return Ok("stopped");
        }
    }
    Ok(if clock.drain(stop).await? {
        "completed"
    } else {
        "stopped"
    })
}

impl Driver<'_, '_> {
    async fn run_day(
        &self,
        day: DayWaves,
        clock: &mut BackfillClock<'_>,
        stop: &mut Stop,
        live: Option<(Instant, Instant)>,
    ) -> Result<bool> {
        if day.buckets.is_empty() {
            return Ok(!stop.requested());
        }
        for bucket in day.buckets {
            for segment in partition_waves(
                bucket.into_iter().filter(|wave| wave.index > day.offset),
                live.is_none(),
            ) {
                if segment.batch {
                    let items = segment
                        .waves
                        .iter()
                        .flat_map(wave_items)
                        .collect::<Vec<_>>();
                    let prepared = self.executor.prepare_chunk(&items).await?;
                    let mut last_done = None;
                    for wave in &segment.waves {
                        if stop.requested() {
                            break;
                        }
                        let terminal = wave.items.iter().all(|item| {
                            prepared
                                .get(&(item.episode.id.clone(), item.step.name.clone()))
                                .and_then(|row| row.get_str("state").ok())
                                .is_some_and(|state| matches!(state, "succeeded" | "declined"))
                        });
                        if !terminal {
                            if !clock.gate(stop).await? {
                                break;
                            }
                            clock.advance_backfill(wave.at).await?;
                            self.executor
                                .execute_wave(&wave_items(wave).collect::<Vec<_>>(), &prepared)
                                .await?;
                        }
                        last_done = Some(wave.index);
                    }
                    if let Some(index) = last_done {
                        save_wave(clock, &day.key, &day.digest, index).await?;
                    }
                    if stop.requested() {
                        return Ok(false);
                    }
                    continue;
                }
                let wave = &segment.waves[0];
                let now = if let Some((started, end)) = live {
                    loop {
                        let observed = clock.bank.clock().await?;
                        match live_admission(&observed, started, end, wave)? {
                            LiveAdmission::Execute(before_gate) => {
                                if !clock.gate(stop).await? {
                                    return Ok(false);
                                }
                                let observed = clock.bank.clock().await?;
                                match live_admission(&observed, started, end, wave)? {
                                    LiveAdmission::Execute(now) => break Some(now),
                                    LiveAdmission::Skip => break None,
                                    LiveAdmission::Wait(at) => {
                                        if !stop.wait_until(at, before_gate).await {
                                            return Ok(false);
                                        }
                                    }
                                }
                            }
                            LiveAdmission::Skip => break None,
                            LiveAdmission::Wait(at) => {
                                if !stop
                                    .wait_until(at, checked_live_time(&observed, started)?)
                                    .await
                                {
                                    return Ok(false);
                                }
                            }
                        }
                    }
                } else {
                    if !clock.gate(stop).await? {
                        return Ok(false);
                    }
                    clock.advance_backfill(wave.at).await?;
                    Some(wave.at)
                };
                if let Some(now) = now {
                    for result in
                        join_all(wave.items.iter().map(|item| self.execute_one(item, now))).await
                    {
                        result?;
                    }
                    save_wave(clock, &day.key, &day.digest, wave.index).await?;
                }
            }
        }
        Ok(true)
    }

    async fn execute_one(&self, item: &Due, now: Instant) -> Result<()> {
        let episode = &item.episode;
        self.executor.execute(episode, &item.step, now).await?;
        if !item.final_step || is_normal(item) {
            return Ok(());
        }
        let mut names = Vec::new();
        let mut declined = Vec::new();
        for step in steps(episode) {
            if step
                .args
                .get("expect_declined")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                declined.push(step.name.clone());
            }
            names.push(step.name);
        }
        self.journal
            .require_success(&episode.id, &names, &declined)
            .await?;
        if episode.kind == "BC" {
            for (role, actor) in &episode.roles {
                if role.starts_with("victim") {
                    self.journal
                        .credit(&episode.window, "B", actor, &episode.id)
                        .await?;
                }
            }
            let mule = account(self.people, &episode.roles["mule"])?;
            self.journal
                .credit(&episode.window, "C", mule, &episode.id)
                .await?;
        } else {
            self.journal
                .credit(
                    &episode.window,
                    scenario_kind(&episode.kind),
                    &episode.id,
                    &episode.id,
                )
                .await?;
        }
        Ok(())
    }
}

fn wave_items(wave: &Wave) -> impl Iterator<Item = (Episode, Step, Instant)> + '_ {
    wave.items
        .iter()
        .map(|item| (item.episode.clone(), item.step.clone(), wave.at))
}

async fn save_wave(
    clock: &mut BackfillClock<'_>,
    key: &str,
    digest: &str,
    offset: usize,
) -> Result<()> {
    clock
        .save(json!({"wave_date": key, "wave_offset": offset, "wave_day_digest": digest}))
        .await
}
