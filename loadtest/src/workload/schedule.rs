use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::Serialize;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::{Actor, Attempt, Client, PairPicker};

const MAX_IN_FLIGHT: usize = 256;
const TRANSFER_AMOUNT: i64 = 100;
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Serialize)]
pub(crate) struct Window {
    pub target_tps: u64,
    pub duration_seconds: f64,
    pub total_sent: usize,
    pub achieved_tps: f64,
    pub status_counts: BTreeMap<u16, usize>,
    pub non_business_success_rate: f64,
    pub client_p50_ms: Option<f64>,
    pub client_p95_ms: Option<f64>,
    pub client_p99_ms: Option<f64>,
    pub expected: usize,
    pub missed: usize,
    pub late: usize,
    pub attempts: Vec<Attempt>,
    pub dispatch: Vec<(usize, f64)>,
    pub business_rejections: BTreeMap<String, usize>,
    pub drain_seconds: f64,
    pub metrics_error: Option<String>,
    pub metrics_before: Option<String>,
    pub metrics_after: Option<String>,
    pub pool_samples: Vec<(f64, f64, f64)>,
}

struct Timing {
    duration: Duration,
    interval_seconds: f64,
    tolerance: Duration,
    expected: usize,
}

impl Timing {
    fn new(tps: u64, seconds: f64) -> Result<Self> {
        let duration = Duration::try_from_secs_f64(seconds).context("invalid workload duration")?;
        ensure!(
            tps > 0 && !duration.is_zero(),
            "rate and duration must be positive"
        );
        let expected = (tps as f64 * seconds).ceil();
        ensure!(
            (1.0..(usize::MAX as f64 + 1.0)).contains(&expected),
            "unrepresentable workload size"
        );
        let interval_seconds = (tps as f64).recip();
        let tolerance = Duration::from_secs_f64((2.0 * interval_seconds).min(0.010));
        Ok(Self {
            duration,
            interval_seconds,
            tolerance,
            expected: expected as usize,
        })
    }

    fn due(&self, start: Instant, seq: usize) -> Instant {
        let seconds = (seq as f64 * self.interval_seconds).min(self.duration.as_secs_f64());
        start + Duration::from_secs_f64(seconds)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Admit,
    Closed,
    Stale,
    Capacity,
}

fn admission(
    now: Instant,
    due: Instant,
    end: Instant,
    tolerance: Duration,
    in_flight: usize,
) -> Admission {
    if now >= end {
        Admission::Closed
    } else if now.saturating_duration_since(due) > tolerance {
        Admission::Stale
    } else if in_flight >= MAX_IN_FLIGHT {
        Admission::Capacity
    } else {
        Admission::Admit
    }
}

struct Completed {
    seq: usize,
    started: Instant,
    late: bool,
    attempt: Attempt,
}

pub(crate) async fn run(
    client: &Client,
    actors: &[Actor],
    scenario: &str,
    tps: u64,
    seconds: f64,
    selector: &mut PairPicker,
) -> Result<Window> {
    let timing = Timing::new(tps, seconds)?;
    selector.validate(scenario, actors.len())?;
    let metrics_before = client.scrape_metrics().await.ok();
    let start = Instant::now();
    let end = start
        .checked_add(timing.duration)
        .context("unrepresentable workload deadline")?;
    let sampling = async {
        if metrics_before.is_some() && seconds > 2.0 {
            sample_pool(client, start, end).await
        } else {
            Vec::new()
        }
    };

    let ((completed, missed, drain_seconds), pool_samples) = tokio::try_join!(
        dispatch_window(client, actors, selector, start, end, &timing),
        async { Ok(sampling.await) }
    )?;

    let (metrics_after, metrics_error) = if metrics_before.is_some() {
        match client.scrape_metrics().await {
            Ok(metrics) => (Some(metrics), None),
            Err(_) => (
                None,
                Some("final metrics unavailable (HTTPError)".to_owned()),
            ),
        }
    } else {
        (
            None,
            Some("initial metrics unavailable (HTTPError)".to_owned()),
        )
    };

    let mut dispatch = Vec::with_capacity(completed.len());
    let mut attempts = Vec::with_capacity(completed.len());
    let mut status_counts = BTreeMap::new();
    let mut business_rejections = BTreeMap::new();
    let (mut late, mut eligible, mut succeeded) = (0, 0, 0);
    for record in completed {
        dispatch.push((record.seq, (record.started - start).as_secs_f64()));
        late += usize::from(record.late);
        *status_counts.entry(record.attempt.status).or_insert(0) += 1;
        if let Some(code) = &record.attempt.business_rejection {
            *business_rejections.entry(code.clone()).or_insert(0) += 1;
        } else {
            eligible += 1;
            succeeded += usize::from(record.attempt.succeeded);
        }
        attempts.push(record.attempt);
    }
    dispatch.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let total_sent = attempts.len();
    let mut latencies: Vec<_> = attempts.iter().map(|attempt| attempt.elapsed_ms).collect();
    latencies.sort_unstable_by(f64::total_cmp);
    Ok(Window {
        target_tps: tps,
        duration_seconds: seconds,
        total_sent,
        achieved_tps: total_sent as f64 / seconds,
        status_counts,
        non_business_success_rate: if eligible == 0 {
            0.0
        } else {
            succeeded as f64 / eligible as f64
        },
        client_p50_ms: percentile(&latencies, 0.50),
        client_p95_ms: percentile(&latencies, 0.95),
        client_p99_ms: percentile(&latencies, 0.99),
        expected: timing.expected,
        missed,
        late,
        attempts,
        dispatch,
        business_rejections,
        drain_seconds,
        metrics_error,
        metrics_before,
        metrics_after,
        pool_samples,
    })
}

async fn dispatch_window(
    client: &Client,
    actors: &[Actor],
    selector: &mut PairPicker,
    start: Instant,
    end: Instant,
    timing: &Timing,
) -> Result<(Vec<Completed>, usize, f64)> {
    let mut transfers = FuturesUnordered::new();
    let mut completed = Vec::new();

    for seq in 0..timing.expected {
        let due = timing.due(start, seq);
        if Instant::now() < due {
            let wake = sleep_until(due);
            tokio::pin!(wake);
            loop {
                tokio::select! {
                    _ = &mut wake => break,
                    Some(result) = transfers.next() => completed.extend(result?),
                }
            }
        }

        match admission(Instant::now(), due, end, timing.tolerance, transfers.len()) {
            Admission::Closed => break,
            Admission::Stale | Admission::Capacity => continue,
            Admission::Admit => {}
        }

        let (sender, receiver) = selector.pick(seq);
        let (sender, receiver) = (&actors[sender], &actors[receiver]);
        transfers.push(async move {
            if Instant::now() >= end {
                return Ok::<_, anyhow::Error>(None);
            }
            let attempt = client
                .transfer(sender, receiver, TRANSFER_AMOUNT, end)
                .await?;
            Ok(attempt.map(|(started, attempt)| Completed {
                seq,
                started,
                late: started.saturating_duration_since(due) > timing.tolerance,
                attempt,
            }))
        });
    }

    while let Some(result) = transfers.next().await {
        completed.extend(result?);
    }
    sleep_until(end).await;
    let drain_seconds = end.elapsed().as_secs_f64();
    let missed = timing.expected - completed.len();
    Ok((completed, missed, drain_seconds))
}

async fn sample_pool(client: &Client, start: Instant, end: Instant) -> Vec<(f64, f64, f64)> {
    let mut samples = Vec::new();
    tokio::select! {
        biased;
        _ = sleep_until(end) => {}
        _ = async {
            loop {
                if let Ok(Ok(raw)) = timeout(SAMPLE_INTERVAL, client.scrape_metrics()).await
                    && let Some((occupied, capacity)) = crate::evidence::pool_occupancy(&raw)
                {
                    let now = Instant::now();
                    if now >= end {
                        break;
                    }
                    samples.push(((now - start).as_secs_f64(), occupied, capacity));
                }
                sleep(SAMPLE_INTERVAL).await;
            }
        } => {}
    }
    samples
}

fn percentile(sorted: &[f64], q: f64) -> Option<f64> {
    sorted
        .get(((q * sorted.len() as f64).ceil() as usize).saturating_sub(1))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn admission_uses_fixed_deadlines_and_never_queues_stale_or_capacity_slots() {
        let timing = Timing::new(20, 0.11).unwrap();
        let start = Instant::now();
        let end = start + timing.duration;
        let due = |seq| timing.due(start, seq);
        let admit =
            |seq, in_flight| admission(Instant::now(), due(seq), end, timing.tolerance, in_flight);
        assert_eq!(timing.expected, 3);
        assert_eq!(due(1) - start, Duration::from_millis(50));
        assert_eq!(due(2) - start, Duration::from_millis(100));
        assert_eq!(admit(0, 0), Admission::Admit);
        advance(Duration::from_millis(60)).await;
        assert_eq!(admit(0, 0), Admission::Stale);
        assert_eq!(admit(1, MAX_IN_FLIGHT), Admission::Capacity);
        assert_eq!(admit(1, MAX_IN_FLIGHT - 1), Admission::Admit);
        advance(Duration::from_nanos(1)).await;
        assert_eq!(admit(1, 0), Admission::Stale);
        advance(Duration::from_millis(50)).await;
        assert_eq!(admit(2, 0), Admission::Closed);
    }
}
