use anyhow::{Result, ensure};
use chrono::{DateTime, NaiveDate, TimeDelta};
use serde_json::Value;

use crate::shared::planning::{
    Due, Instant, KST, Wave, in_maintenance_window, instant, isoformat, maintenance_minutes,
};
use crate::shared::truth::RecoveryError;

use super::RunConfig;

const CHUNK_LIMIT: usize = 256;
const PAUSE_BACKLOG: i64 = 50_000;
const RESUME_BACKLOG: i64 = 10_000;

pub fn pause_for_backlog(paused: bool, backlog: i64) -> bool {
    if paused {
        backlog >= RESUME_BACKLOG
    } else {
        backlog > PAUSE_BACKLOG
    }
}

pub(super) fn is_normal(item: &Due) -> bool {
    item.episode.kind.starts_with("normal_")
}

#[derive(Debug)]
pub struct Segment {
    pub batch: bool,
    pub waves: Vec<Wave>,
}

pub(super) fn conflict(message: impl Into<String>) -> RecoveryError {
    RecoveryError::Conflict(message.into())
}

pub(super) fn midnight(day: NaiveDate) -> Instant {
    instant(day, 0, 0, 0)
}

pub(super) fn iso(at: Instant) -> String {
    isoformat(&at)
}

pub(super) fn timestamp(value: &Value) -> Option<Instant> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|at| at.with_timezone(&KST))
}

pub(super) fn checkpoint_time(progress: &Value, field: &str) -> Result<Instant, RecoveryError> {
    timestamp(&progress[field]).ok_or_else(|| conflict(format!("recorded {field} is malformed")))
}

pub(super) fn checkpoint_date(progress: &Value, field: &str) -> Result<NaiveDate, RecoveryError> {
    progress[field]
        .as_str()
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| conflict(format!("recorded {field} is malformed")))
}

pub(super) fn enabled(progress: &Value, field: &str) -> bool {
    progress[field].as_bool() == Some(true)
}

pub fn validate_run(run: &RunConfig) -> Result<()> {
    ensure!(
        run.workers > 0 && run.bucket_seconds > 0 && run.live_seconds > 0 && run.days > 0,
        "days, workers, bucket size and live duration must be positive"
    );
    ensure!(
        run.workers <= 64 && run.bucket_seconds <= 3600,
        "at most 64 workers and 3600 seconds per bucket are supported"
    );
    Ok(())
}

pub(super) fn live_end(start: Instant, seconds: i64) -> Result<Instant> {
    TimeDelta::try_seconds(seconds)
        .and_then(|duration| start.checked_add_signed(duration))
        .ok_or_else(|| anyhow::anyhow!("live end is out of range"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutoverAction {
    VerifyCheckpoint,
    AwaitOriginal,
    SendSwitch,
    AdoptCommitted,
}

pub fn cutover_action(observed: &Value, progress: &Value) -> Result<CutoverAction, RecoveryError> {
    if progress.get("live_started").is_some() {
        return Ok(CutoverAction::VerifyCheckpoint);
    }
    match (
        observed["mode"].as_str(),
        enabled(progress, "live_intended"),
    ) {
        (Some("BACKFILL"), false) => Ok(CutoverAction::SendSwitch),
        (Some("BACKFILL"), true) => Ok(CutoverAction::AwaitOriginal),
        (Some("LIVE"), true) => Ok(CutoverAction::AdoptCommitted),
        (Some("LIVE"), false) => Err(conflict(
            "bank entered LIVE without a matching durable intention",
        )),
        _ => Err(conflict("bank reported an unknown mode during cutover")),
    }
}

pub fn live_anchor(observed: &Value, planned: Instant) -> Result<Instant, RecoveryError> {
    if observed["mode"] != "LIVE" {
        return Err(conflict("bank is no longer in the recorded LIVE mode"));
    }
    let start = timestamp(&observed["live_started_at"]);
    let now = timestamp(&observed["business_time"]);
    let (Some(start), Some(now)) = (start, now) else {
        return Err(conflict("bank did not report a valid committed LIVE start"));
    };
    if start.date_naive() != planned.with_timezone(&KST).date_naive()
        || (start - now) > TimeDelta::seconds(1)
    {
        return Err(conflict(
            "committed LIVE start is outside the planned cutover",
        ));
    }
    Ok(start)
}

pub fn checked_live_time(observed: &Value, started: Instant) -> Result<Instant, RecoveryError> {
    if live_anchor(observed, started)? != started {
        return Err(conflict(
            "bank LIVE start differs from the recorded checkpoint",
        ));
    }
    timestamp(&observed["business_time"])
        .ok_or_else(|| conflict("bank did not report a valid committed LIVE start"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum LiveAdmission {
    Wait(Instant),
    Skip,
    Execute(Instant),
}

pub fn live_admission(
    observed: &Value,
    started: Instant,
    end: Instant,
    wave: &Wave,
) -> Result<LiveAdmission, RecoveryError> {
    let minutes = maintenance_minutes().map_err(|error| conflict(error.to_string()))?;
    live_admission_with_maintenance(observed, started, end, wave, minutes)
}

pub fn live_admission_with_maintenance(
    observed: &Value,
    started: Instant,
    end: Instant,
    wave: &Wave,
    minutes: u32,
) -> Result<LiveAdmission, RecoveryError> {
    let now = checked_live_time(observed, started)?;
    if now >= end {
        if wave.items.iter().all(is_normal) {
            return Ok(LiveAdmission::Skip);
        }
        return Err(conflict(
            "live measurement window expired before the next operation",
        ));
    }
    let admitted_at = wave.at.max(started);
    if admitted_at > now {
        return Ok(LiveAdmission::Wait(admitted_at));
    }
    if wave.at.date_naive() != now.date_naive()
        && wave.items.iter().any(|item| item.episode.kind == "D")
    {
        return Err(conflict("a live D operation missed its planned KST date"));
    }
    if in_maintenance_window(now, minutes) {
        let reopen = midnight(now.date_naive()) + TimeDelta::minutes(i64::from(minutes));
        return Ok(LiveAdmission::Wait(reopen.min(end)));
    }
    Ok(LiveAdmission::Execute(now))
}

pub fn validate_clock_target(
    current: Instant,
    intended: Option<Instant>,
    target: Instant,
) -> Result<(), RecoveryError> {
    if target < current || intended.is_some_and(|at| at != target) {
        return Err(conflict(
            "clock checkpoint does not match the next planned action",
        ));
    }
    Ok(())
}

pub fn validate_backfill_observation(
    current: Instant,
    intended: Option<Instant>,
    target: Instant,
    observed: Instant,
) -> Result<(), RecoveryError> {
    if intended.is_none() && observed != current {
        return Err(conflict("bank clock changed outside the fixture"));
    }
    if observed != current && observed != target {
        return Err(conflict(
            "bank clock drifted or overshot the intended instant",
        ));
    }
    Ok(())
}

pub fn partition_waves(waves: impl IntoIterator<Item = Wave>, allow_batch: bool) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut chunk_ops = 0;
    for wave in waves {
        let batch = allow_batch && wave.items.iter().all(is_normal);
        if !batch
            || segments.last().is_none_or(|segment| !segment.batch)
            || chunk_ops + wave.items.len() > CHUNK_LIMIT
        {
            chunk_ops = 0;
            segments.push(Segment {
                batch,
                waves: Vec::new(),
            });
        }
        chunk_ops += wave.items.len();
        segments
            .last_mut()
            .expect("active segment")
            .waves
            .push(wave);
    }
    segments
}

pub fn checkpoint_offset(
    progress: &Value,
    date_key: &str,
    wave_count: usize,
    digest: &str,
) -> Result<usize, RecoveryError> {
    if progress["wave_date"] != date_key {
        return Ok(0);
    }
    let invalid = || {
        conflict(format!(
            "invalid stage 6 wave checkpoint offset for {date_key}"
        ))
    };
    let offset = match progress.get("wave_offset") {
        None => 0,
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(invalid)?,
    };
    if offset > 0 && progress["wave_day_digest"] != digest {
        return Err(conflict(format!(
            "stage 6 wave checkpoint digest differs for {date_key}"
        )));
    }
    if offset > wave_count {
        return Err(invalid());
    }
    Ok(offset)
}
