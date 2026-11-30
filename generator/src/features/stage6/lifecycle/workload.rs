use std::collections::BTreeMap;

use anyhow::Result;
use chrono::{Days, NaiveDate};
use serde_json::Value;

use crate::shared::planning::{
    Due, Episode, Instant, Schedule, ScheduleConfig, Wave, checkpoint_digest, day_buckets,
    index_scenarios, plan_stage6, work_for_day,
};

use super::RunConfig;
use super::timing::{checkpoint_offset, is_normal, midnight};

pub(super) struct Workload<'a> {
    pub run: &'a RunConfig,
    pub config: &'a ScheduleConfig,
    pub seed: i64,
    pub numbers: Vec<String>,
    pub schedule: Schedule,
    pub first: Instant,
    pub preparation: Instant,
    pub backfill_end: Instant,
    pub inputs: Value,
    scenario_days: BTreeMap<NaiveDate, Vec<Episode>>,
}

impl<'a> Workload<'a> {
    pub fn build(config: &'a ScheduleConfig, run: &'a RunConfig, seed: i64) -> Result<Self> {
        run.first
            .checked_add_days(Days::new(run.days as u64))
            .ok_or_else(|| anyhow::anyhow!("backfill end date is out of range"))?;
        let (numbers, schedule, inputs) = plan_stage6(config, run, i128::from(seed))?;
        let first = midnight(run.first);
        let preparation = if schedule.dormant.is_empty() {
            first
        } else {
            midnight(
                run.first
                    .checked_sub_days(Days::new(366))
                    .ok_or_else(|| anyhow::anyhow!("preparation date is out of range"))?,
            )
        };
        let backfill_end = run.backfill_end();
        let scenario_days = index_scenarios(&schedule);
        Ok(Self {
            run,
            config,
            seed,
            numbers,
            schedule,
            first,
            preparation,
            backfill_end,
            inputs,
            scenario_days,
        })
    }

    fn day(&self, day: NaiveDate, live_end: Option<Instant>) -> Vec<Due> {
        let scenarios = self
            .scenario_days
            .get(&day)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut due = work_for_day(
            &self.schedule,
            self.config,
            self.run,
            self.seed,
            day,
            scenarios,
            live_end.is_some(),
        );
        if let Some(end) = live_end {
            let planned = self.run.live_at.expect("a live run has a planned start");
            due.retain(|item| item.at >= planned && (!is_normal(item) || item.at < end));
        } else {
            due.retain(|item| item.at < self.backfill_end);
        }
        due
    }
}

pub(super) struct DayWaves {
    pub key: String,
    pub digest: String,
    pub offset: usize,
    pub buckets: Vec<Vec<Wave>>,
}

impl DayWaves {
    pub fn new(
        workload: &Workload<'_>,
        progress: &Value,
        day: NaiveDate,
        live_end: Option<Instant>,
    ) -> Result<Self> {
        let phase = if live_end.is_some() {
            "live"
        } else {
            "backfill"
        };
        let key = format!("{phase}:{day}");
        let buckets = day_buckets(
            &workload.day(day, live_end),
            workload.run.workers,
            workload.run.bucket_seconds,
        );
        let digest = checkpoint_digest(&buckets);
        let offset =
            checkpoint_offset(progress, &key, buckets.iter().map(Vec::len).sum(), &digest)?;
        Ok(Self {
            key,
            digest,
            offset,
            buckets,
        })
    }
}
