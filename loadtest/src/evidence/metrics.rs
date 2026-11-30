use std::{collections::BTreeMap, sync::LazyLock};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::Serialize;

const TRANSFER: &str = "bank_http_request_duration_seconds";
const STATEMENT: &str = "bank_db_statement_duration_seconds";
const POOL: &str = "bank_db_pool_acquire_wait_seconds";
const TX: &[(&str, &str)] = &[
    ("listener", "GENERATOR"),
    ("endpoint", "/v2.0/transfer/withdraw/fin_num"),
];
const LOCK: &[(&str, &str)] = &[("statement", "ledger.lock_accounts")];

static SAMPLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^([a-zA-Z_:][a-zA-Z0-9_:]*)(?:\{([^}]*)\})?\s+([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?|[+-]?Inf|NaN)$"
).unwrap()
});
static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([a-zA-Z_][a-zA-Z0-9_]*)="((?:\\.|[^"\\])*)""#).unwrap());

type Labels = BTreeMap<String, String>;

struct Sample<'a> {
    name: &'a str,
    labels: Labels,
    value: f64,
}

impl Sample<'_> {
    fn matches(&self, labels: &[(&str, &str)]) -> bool {
        labels
            .iter()
            .all(|(key, value)| self.labels.get(*key).is_some_and(|actual| actual == value))
    }
}

struct Snapshot<'a>(Vec<Sample<'a>>);

impl<'a> Snapshot<'a> {
    fn parse(text: &'a str) -> Self {
        Self(
            text.lines()
                .filter_map(|line| {
                    let captures = SAMPLE.captures(line.trim())?;
                    let value = captures[3]
                        .parse::<f64>()
                        .ok()
                        .filter(|value| !value.is_nan())?;
                    let labels = captures.get(2).map_or_else(Labels::new, |raw| {
                        LABEL
                            .captures_iter(raw.as_str())
                            .map(|label| {
                                (
                                    label[1].to_owned(),
                                    label[2].replace(r#"\""#, "\"").replace(r"\\", "\\"),
                                )
                            })
                            .collect()
                    });
                    Some(Sample {
                        name: captures.get(1)?.as_str(),
                        labels,
                        value,
                    })
                })
                .collect(),
        )
    }

    fn sum(&self, name: &str, labels: &[(&str, &str)]) -> f64 {
        self.0
            .iter()
            .filter(|sample| sample.name == name && sample.matches(labels))
            .map(|sample| sample.value)
            .sum()
    }

    fn gauge(&self, name: &str) -> f64 {
        self.0
            .iter()
            .filter(|sample| sample.name == name)
            .map(|sample| sample.value)
            .reduce(f64::max)
            .unwrap_or(0.0)
    }

    fn series(
        &self,
        name: &str,
        match_labels: &[(&str, &str)],
    ) -> Result<BTreeMap<Labels, BTreeMap<u64, f64>>> {
        let bucket = format!("{name}_bucket");
        let count = format!("{name}_count");
        let mut series = BTreeMap::<Labels, BTreeMap<u64, f64>>::new();
        for sample in self.0.iter().filter(|sample| sample.matches(match_labels)) {
            let bound = if sample.name == bucket {
                let bound = sample
                    .labels
                    .get("le")
                    .context("missing histogram bound")?
                    .parse::<f64>()?;
                ensure!(bound > 0.0, "invalid histogram bound");
                bound.to_bits()
            } else if sample.name == count {
                0
            } else {
                continue;
            };
            ensure!(
                sample.value.is_finite() && sample.value >= 0.0,
                "invalid histogram count"
            );
            let mut labels = sample.labels.clone();
            labels.remove("le");
            ensure!(
                series
                    .entry(labels)
                    .or_default()
                    .insert(bound, sample.value)
                    .is_none(),
                "duplicate histogram sample"
            );
        }
        Ok(series)
    }
}

fn delta(
    before: &Snapshot<'_>,
    after: &Snapshot<'_>,
    metric: &str,
    labels: &[(&str, &str)],
) -> Result<BTreeMap<u64, f64>> {
    let baseline = before.series(metric, labels)?;
    let final_series = after.series(metric, labels)?;
    ensure!(
        baseline.keys().all(|key| final_series.contains_key(key)),
        "histogram series disappeared"
    );
    let common_bounds = final_series
        .values()
        .next()
        .map(|series| series.keys().copied().collect::<Vec<_>>());
    let mut total = BTreeMap::<_, f64>::new();
    for (key, final_buckets) in &final_series {
        let before = baseline.get(key);
        ensure!(
            common_bounds
                .as_ref()
                .is_none_or(|bounds| final_buckets.keys().copied().eq(bounds.iter().copied()))
                && before.is_none_or(|existing| existing.keys().eq(final_buckets.keys())),
            "histogram bounds changed"
        );
        let diff = |bound: u64| {
            final_buckets
                .get(&bound)
                .map(|value| value - before.and_then(|b| b.get(&bound)).unwrap_or(&0.0))
        };
        let count = diff(0).context("missing histogram count")?;
        ensure!(
            Some(count) == diff(f64::INFINITY.to_bits()),
            "histogram count does not match buckets"
        );
        let mut last = 0.0;
        for bound in final_buckets.keys().copied().filter(|bound| *bound != 0) {
            let value = diff(bound).context("missing histogram bucket")?;
            ensure!(
                value >= last && value.fract() == 0.0,
                "histogram counter reset or invalid bucket"
            );
            *total.entry(bound).or_default() += value;
            last = value;
        }
    }
    Ok(total)
}

fn quantile(buckets: &BTreeMap<u64, f64>, q: f64) -> Option<f64> {
    let total = *buckets.last_key_value()?.1;
    if total <= 0.0 {
        return None;
    }
    let rank = q * total;
    let (mut prev_bound, mut prev_count) = (0.0, 0.0);
    for (&bound, &count) in buckets {
        let bound = f64::from_bits(bound);
        if count >= rank {
            if !bound.is_finite() {
                return None;
            }
            return Some(if count > prev_count {
                prev_bound + (bound - prev_bound) * (rank - prev_count) / (count - prev_count)
            } else {
                bound
            });
        }
        (prev_bound, prev_count) = (bound, count);
    }
    Some(prev_bound)
}

#[derive(Serialize)]
pub(crate) struct Server {
    pub transfer_count: usize,
    pub transfer_p50_ms: Option<f64>,
    pub transfer_p95_ms: Option<f64>,
    pub transfer_p99_ms: Option<f64>,
    pub lock_wait_count: usize,
    pub lock_wait_p95_ms: Option<f64>,
    lock_wait_mean_ms: Option<f64>,
    deadlock_retries: usize,
    outbox_full_events: usize,
    outbox_relay_errors: usize,
    outbox_undelivered_end: i64,
    daily_close_mismatches: i64,
    pub limiting_resource: &'static str,
    pub pool_saturated: bool,
    pub status_counts: BTreeMap<u16, usize>,
}

pub(crate) fn pool_occupancy(text: &str) -> Option<(f64, f64)> {
    let snapshot = Snapshot::parse(text);
    let capacity = snapshot.gauge("bank_db_pool_capacity");
    let occupied = snapshot.gauge("bank_db_pool_in_use");
    (capacity.is_finite() && capacity > 0.0 && occupied >= 0.0 && occupied <= capacity)
        .then_some((occupied, capacity))
}

pub(crate) fn summarize(before: &str, after: &str) -> Result<Server> {
    let before = Snapshot::parse(before);
    let after = Snapshot::parse(after);
    let tx = delta(&before, &after, TRANSFER, TX)?;
    let lock = delta(&before, &after, STATEMENT, LOCK)?;
    let pool = delta(&before, &after, POOL, &[])?;
    let count = |buckets: &BTreeMap<u64, f64>| {
        buckets
            .get(&f64::INFINITY.to_bits())
            .copied()
            .unwrap_or(0.0) as usize
    };
    let counter = |name| (after.sum(name, &[]) - before.sum(name, &[])).round() as usize;
    let mut status_counts = BTreeMap::new();
    for sample in after.0.iter().filter(|sample| {
        sample.name == "bank_http_request_duration_seconds_count" && sample.matches(TX)
    }) {
        let status = sample.labels.get("status").context("missing HTTP status")?;
        let code = status.parse::<u16>()?;
        ensure!(
            (100..=599).contains(&code) && status == &code.to_string(),
            "invalid HTTP status"
        );
        if let std::collections::btree_map::Entry::Vacant(entry) = status_counts.entry(code) {
            let mut labels = TX.to_vec();
            labels.push(("status", status));
            entry.insert(count(&delta(&before, &after, TRANSFER, &labels)?));
        }
    }
    let ms = |buckets: &BTreeMap<u64, f64>, q| quantile(buckets, q).map(|value| value * 1000.0);
    let p95 = ms(&tx, 0.95);
    let lock_p95 = ms(&lock, 0.95);
    let lock_count = count(&lock);
    let lock_sum = after.sum("bank_db_statement_duration_seconds_sum", LOCK)
        - before.sum("bank_db_statement_duration_seconds_sum", LOCK);
    let deadlocks = counter("bank_deadlock_retries_total");
    let full = counter("bank_outbox_full_total");
    let pool_saturated = after.gauge("bank_db_pool_capacity") > 0.0
        && p95
            .zip(ms(&pool, 0.95))
            .is_some_and(|(p95, wait)| wait >= 50.0_f64.max(p95 * 0.4));
    let limiting_resource = if full > 0 {
        "outbox_tablespace"
    } else if deadlocks > 0
        || p95
            .zip(lock_p95)
            .is_some_and(|(p95, wait)| p95 > 0.0 && wait >= p95 * 0.4)
    {
        "row_lock_wait"
    } else if p95.is_some_and(|p95| p95 > 300.0) {
        if pool_saturated { "db_pool" } else { "unknown" }
    } else {
        "none_saturated"
    };
    Ok(Server {
        transfer_count: count(&tx),
        transfer_p50_ms: ms(&tx, 0.5),
        transfer_p95_ms: p95,
        transfer_p99_ms: ms(&tx, 0.99),
        lock_wait_count: lock_count,
        lock_wait_p95_ms: lock_p95,
        lock_wait_mean_ms: (lock_count > 0 && lock_sum.is_finite())
            .then(|| lock_sum / lock_count as f64 * 1000.0),
        deadlock_retries: deadlocks,
        outbox_full_events: full,
        outbox_relay_errors: counter("bank_outbox_relay_errors_total"),
        outbox_undelivered_end: after.gauge("bank_outbox_undelivered").round() as i64,
        daily_close_mismatches: after.gauge("bank_daily_close_mismatches").round() as i64,
        limiting_resource,
        pool_saturated,
        status_counts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_uses_delta_and_rejects_reset() {
        let old = Snapshot::parse("h_bucket{le=\"0.1\"} 1\nh_bucket{le=\"+Inf\"} 2\nh_count 2");
        let new = Snapshot::parse("h_bucket{le=\"0.1\"} 3\nh_bucket{le=\"+Inf\"} 4\nh_count 4");
        let counts = delta(&old, &new, "h", &[]).unwrap();
        assert_eq!(quantile(&counts, 0.5), Some(0.05));
        assert!(delta(&new, &old, "h", &[]).is_err());
    }

    #[test]
    fn validates_pool_gauges() {
        assert_eq!(
            pool_occupancy("bank_db_pool_capacity 12\nbank_db_pool_in_use 11"),
            Some((11.0, 12.0))
        );
        assert_eq!(
            pool_occupancy("bank_db_pool_capacity 12\nbank_db_pool_in_use 13"),
            None
        );
    }
}
