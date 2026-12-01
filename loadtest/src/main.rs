mod evidence;
mod host;
mod oracle;
mod workload;

use std::{
    env,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, ensure};
use chrono::{DateTime, FixedOffset, Timelike, Utc};
use clap::Parser;
use serde_json::{Value, json};
use uuid::Uuid;

use evidence::{N3_STEPS, Server, Verdict};
use host::HostVerifier;
use oracle::OracleVerifier;
use workload::{Client, PairPicker};

#[derive(Parser)]
#[command(disable_version_flag = true, about = "Saltation transfer load tests")]
struct Args {
    #[arg(long, env = "SALTATION_BANK_URL", default_value = "http://bank:8081")]
    bank_url: String,
    #[arg(
        long,
        env = "SALTATION_METRICS_URL",
        default_value = "http://bank:9100"
    )]
    metrics_url: String,
    #[arg(
        long,
        env = "SALTATION_REPORT_DIR",
        default_value = "/evidence/loadtest"
    )]
    report_dir: PathBuf,
    #[arg(long, env = "SALTATION_VERIFY_REVISION")]
    revision: Option<String>,
    #[arg(
        long,
        default_value = "0",
        allow_negative_numbers = true,
        help = "Seconds to wait for normal daily close after qualification workloads."
    )]
    wait_close: f64,
    #[arg(
        long,
        default_value = "220",
        allow_negative_numbers = true,
        help = "Total actors to seed."
    )]
    senders: i64,
    #[arg(long, help = "Require complete primary-host acceptance evidence.")]
    qualify: bool,
    #[arg(
        long,
        requires = "qualify",
        value_name = "CONTAINER",
        help = "Qualify a private OCI Classic stack with this external edge connector."
    )]
    classic_edge: Option<String>,
    #[arg(long, help = "Use ten-second windows.")]
    smoke: bool,
    #[arg(
        long,
        allow_negative_numbers = true,
        help = "Override the duration of each window in seconds."
    )]
    duration: Option<f64>,
    #[arg(
        long,
        default_value = "50",
        allow_negative_numbers = true,
        help = "Offered transactions per second for N-1 and N-2."
    )]
    tps: i64,
    #[arg(
        long,
        default_value = "25,50,100,200",
        help = "Comma-separated offered rates for N-3."
    )]
    steps: String,
    #[arg(value_parser = ["n1", "n2", "n3", "all"])]
    command: String,
}

impl Args {
    fn steps(&self) -> Result<Vec<u64>> {
        let steps = self
            .steps
            .split(',')
            .map(|step| step.trim().parse::<u64>())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ensure!(
            self.tps > 0 && steps.iter().all(|step| *step > 0),
            "rates must be positive"
        );
        ensure!(
            self.duration
                .is_none_or(|value| value.is_finite() && value > 0.0),
            "duration must be positive and finite"
        );
        if self.qualify {
            ensure!(
                self.command == "all"
                    && !self.smoke
                    && self.duration.is_none()
                    && self.tps == 50
                    && steps == N3_STEPS
                    && self.senders >= 201,
                "qualification requires all with the prescribed rates, durations and sender count"
            );
        }
        ensure!(
            self.wait_close.is_finite() && self.wait_close >= 0.0,
            "wait-close must be finite and nonnegative"
        );
        if self.qualify {
            ensure!(
                self.revision.as_ref().is_some_and(|rev| rev.len() == 40
                    && rev
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))),
                "qualification requires the deployed 40-character Git revision"
            );
        }
        Ok(steps)
    }

    fn duration(&self, default: f64) -> f64 {
        self.duration
            .unwrap_or(if self.smoke { 10.0 } else { default })
    }

    fn includes(&self, name: &str) -> bool {
        self.command == name || self.command == "all"
    }
}

const SCENARIOS: [(&str, f64); 3] = [("n1", 600.0), ("n2", 300.0), ("n3", 180.0)];

fn maintenance(state: &Value, duration: f64, minutes: i64) -> Result<()> {
    let Some(raw) = state["business_time"].as_str() else {
        return Ok(());
    };
    let timezone = FixedOffset::east_opt(9 * 3600).expect("valid UTC offset");
    let start = DateTime::parse_from_rfc3339(raw)?.with_timezone(&timezone);
    let in_window =
        |time: DateTime<FixedOffset>| time.hour() == 0 && i64::from(time.minute()) < minutes;
    ensure!(
        !in_window(start),
        "bank business_time {} is inside the daily maintenance window (00:00-00:{minutes:02} KST)",
        start.to_rfc3339()
    );
    if state["mode"]
        .as_str()
        .is_some_and(|mode| mode.eq_ignore_ascii_case("LIVE"))
    {
        let elapsed = chrono::Duration::from_std(Duration::try_from_secs_f64(duration)?)?;
        let end = start
            .checked_add_signed(elapsed)
            .ok_or_else(|| anyhow::anyhow!("invalid workload duration"))?;
        ensure!(
            !in_window(end) && end.date_naive() == start.date_naive(),
            "LIVE loadtest window {}..{} overlaps the daily maintenance window (00:00-00:{minutes:02} KST)",
            start.to_rfc3339(),
            end.to_rfc3339()
        );
    }
    Ok(())
}

#[derive(Default)]
struct Run {
    reports: Vec<Value>,
    errors: Vec<String>,
    failures: Vec<String>,
    host: Value,
}

struct Scenario {
    name: &'static str,
    data: Value,
    verdict: Verdict,
}

impl Scenario {
    fn apply_proof(&mut self, proof: Value, failures: &mut Vec<String>) {
        match self.verdict.oracle(&proof) {
            Some(passed) => {
                self.data["n5"] = proof;
                if !passed {
                    failures.push(format!("{}: N-5", self.name));
                }
            }
            None => self
                .verdict
                .incomplete("N-5 Oracle proof", "invalid Oracle counters"),
        }
    }

    fn oracle_gap(&mut self, error: oracle::Incomplete, failures: &mut Vec<String>) {
        if error.diagnostics["observed_counters"]
            .as_object()
            .is_some_and(|counters| {
                counters
                    .values()
                    .any(|value| value.as_u64().is_some_and(|value| value > 0))
            })
        {
            failures.push(format!("{}: N-5", self.name));
        }
        if self.data["n5"].is_null() || error.diagnostics["pending_daily_close"].is_array() {
            self.data["n5"] = error.diagnostics;
        } else if let Some(diagnostics) = error
            .diagnostics
            .as_object()
            .filter(|value| !value.is_empty())
        {
            self.data["n5"]["final_diagnostics"] = json!(diagnostics);
        }
        self.verdict.incomplete("N-5 Oracle proof", error.message);
    }

    fn finish(self, args: &Args, id: &str, result: &mut Run) -> Result<()> {
        if !self.verdict.complete {
            result.errors.push(format!(
                "{}: incomplete workload, metric or verification evidence",
                self.name
            ));
        } else if !self.verdict.passed() {
            result.failures.push(self.name.into());
        }
        result.reports.push(evidence::report(
            &args.report_dir,
            id,
            self.name,
            &self.data,
            &self.verdict,
            !args.qualify,
        )?);
        Ok(())
    }
}

fn classify(server: Option<&Server>, pool: &[(f64, f64, f64)], host_limit: &str) -> String {
    let mut limit = server.map_or("unknown", |x| x.limiting_resource);
    let pool_full = pool
        .iter()
        .filter(|(_, used, capacity)| used == capacity)
        .take(2)
        .count()
        >= 2;
    if server.is_some_and(|x| x.pool_saturated) && pool_full && limit == "row_lock_wait"
        || limit == "db_pool" && !pool_full
    {
        limit = "ambiguous";
    }
    if limit == "unknown" {
        host_limit.into()
    } else if host_limit != "unknown" && host_limit != limit {
        "ambiguous".into()
    } else {
        limit.into()
    }
}

async fn run_scenario(
    args: &Args,
    client: &Client,
    actors: &[workload::Actor],
    name: &'static str,
    seconds: f64,
    rates: &[u64],
) -> Result<(Scenario, Vec<workload::Attempt>, bool)> {
    let mut selector = PairPicker::new(name, actors.len());
    let (mut windows, mut servers, mut resources, mut data) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut failed = false;
    let capture_resource = args.qualify && name == "n3";
    let mut resource_complete = true;
    for &tps in rates {
        let before = capture_resource.then(host::capture_resource);
        let window = match workload::run(client, actors, name, tps, seconds, &mut selector).await {
            Ok(window) => window,
            Err(_) => {
                failed = true;
                break;
            }
        };
        let after = capture_resource.then(host::capture_resource);
        let mut doc = serde_json::to_value(&window)?;
        let server_result = window
            .metrics_before
            .as_deref()
            .zip(window.metrics_after.as_deref())
            .map(|(baseline, final_snapshot)| evidence::summarize(baseline, final_snapshot));
        let server = match server_result {
            Some(Ok(server)) => Some(server),
            Some(Err(_)) => {
                doc["metrics_error"] = json!("invalid server metrics");
                None
            }
            None => None,
        };
        let host_limit = before
            .as_ref()
            .zip(after.as_ref())
            .and_then(|(before, after)| host::classify_resource(before, after));
        resource_complete &= !capture_resource || host_limit.is_some();
        resources.push(classify(
            server.as_ref(),
            &window.pool_samples,
            host_limit.unwrap_or("unknown"),
        ));
        doc["server"] = serde_json::to_value(&server)?;
        doc["server_completion_tps"] =
            json!(server.as_ref().map(|server| server.transfer_count as f64
                / (window.duration_seconds + window.drain_seconds)));
        doc["resource_before"] = json!(before);
        doc["resource_after"] = json!(after);
        data.push(doc);
        servers.push(server);
        windows.push(window);
    }
    let mut verdict =
        evidence::evaluate(name, &windows, &servers, &resources, &actors[0].account_no);
    if !resource_complete {
        verdict.incomplete(
            "Linux resource evidence",
            "missing or invalid N-3 resource sample",
        );
    }
    if failed {
        verdict.incomplete("Run completed", "workload could not finish");
    }
    let attempts = windows
        .into_iter()
        .flat_map(|window| window.attempts)
        .collect();
    Ok((
        Scenario {
            name,
            data: json!({ "windows": data }),
            verdict,
        },
        attempts,
        failed,
    ))
}

async fn exercise(
    args: &Args,
    id: &str,
    steps: &[u64],
    verify_oracle: bool,
    result: &mut Run,
) -> Result<bool> {
    let client = Client::new(&args.bank_url, &args.metrics_url)?;
    ensure!(client.healthz().await?, "bank health check failed");
    let maintenance_minutes =
        env::var("SALTATION_MAINTENANCE_MINUTES").unwrap_or_else(|_| "30".into());
    let minutes = if maintenance_minutes.trim().is_empty() {
        30
    } else {
        maintenance_minutes.trim().parse()?
    };
    if minutes > 0
        && let Ok(clock) = client.clock_state().await
    {
        let duration = SCENARIOS
            .iter()
            .filter(|(name, _)| args.includes(name))
            .map(|(name, duration)| {
                args.duration(*duration)
                    * if *name == "n3" {
                        steps.len() as f64
                    } else {
                        1.0
                    }
            })
            .sum();
        if let Err(error) = maintenance(&clock, duration, minutes) {
            result.errors.push(error.to_string());
            return Ok(false);
        }
    }
    let run_tag = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() % 900;
    let min_actors = if matches!(args.command.as_str(), "n2" | "all") {
        201
    } else {
        20
    };
    let actors =
        workload::prepare_actors(&client, args.senders.max(min_actors).try_into()?, run_tag)
            .await?;
    let accounts = actors
        .iter()
        .map(|actor| actor.account_no.clone())
        .collect::<Vec<_>>();
    let mut pending = Vec::new();
    let mut complete = true;
    for (name, default) in SCENARIOS {
        if !args.includes(name) {
            continue;
        }
        eprintln!("{id}: starting {name}");
        let mut oracle = if verify_oracle {
            match OracleVerifier::start(&accounts).await {
                Ok(verifier) => Some(verifier),
                Err(error) => {
                    result.errors.push(format!("{name}: {}", error.message));
                    complete = false;
                    break;
                }
            }
        } else {
            None
        };
        let rate = [args.tps as u64];
        let rates = if name == "n3" { steps } else { &rate };
        let (mut scenario, attempts, failed) =
            run_scenario(args, &client, &actors, name, args.duration(default), rates).await?;
        if let Some(mut verifier) = oracle.take() {
            match verifier.verify(&attempts).await {
                Ok(proof) => scenario.apply_proof(proof, &mut result.failures),
                Err(error)
                    if args.wait_close > 0.0
                        && error.diagnostics["pending_daily_close"]
                            .as_array()
                            .is_some_and(|closings| !closings.is_empty()) =>
                {
                    if error.diagnostics["observed_counters"]
                        .as_object()
                        .is_some_and(|counters| {
                            counters
                                .values()
                                .any(|value| value.as_u64().is_some_and(|value| value > 0))
                        })
                    {
                        result.failures.push(format!("{name}: N-5"));
                    }
                    scenario.data["n5"] = error.diagnostics;
                    pending.push((scenario, verifier));
                    if failed {
                        complete = false;
                        break;
                    }
                    continue;
                }
                Err(error) => scenario.oracle_gap(error, &mut result.failures),
            }
        }
        scenario.finish(args, id, result)?;
        if failed {
            complete = false;
            break;
        }
    }
    if !pending.is_empty() {
        eprintln!("{id}: waiting for normal daily close");
        let wait = Duration::try_from_secs_f64(args.wait_close)?;
        let deadline = Instant::now()
            .checked_add(wait)
            .ok_or_else(|| anyhow::anyhow!("invalid close wait"))?;
        for (mut scenario, mut verifier) in pending {
            loop {
                match verifier.verify_daily_close().await {
                    Ok(proof) => {
                        scenario.apply_proof(proof, &mut result.failures);
                        break;
                    }
                    Err(error) => {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            scenario.oracle_gap(error, &mut result.failures);
                            break;
                        }
                        tokio::time::sleep(remaining.min(Duration::from_secs(30))).await;
                    }
                }
            }
            scenario.finish(args, id, result)?;
        }
    }
    Ok(complete)
}

fn run_outcome(qualify: bool, completed: bool, result: &Run, expected: usize) -> &'static str {
    if qualify {
        if !result.failures.is_empty() {
            "FAIL"
        } else if !completed
            || !result.errors.is_empty()
            || result.host.is_null()
            || result.reports.len() != expected
        {
            "INCOMPLETE"
        } else {
            "PASS"
        }
    } else if completed && result.reports.len() == expected {
        "EXPLORATORY"
    } else {
        "INCOMPLETE"
    }
}

async fn run(args: Args) -> Result<u8> {
    let id = format!(
        "{}-{}",
        Utc::now().format("%Y%m%dT%H%M%SZ"),
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let steps = match args.steps() {
        Ok(steps) => steps,
        Err(error) => {
            return evidence::summary(
                &args.report_dir,
                &id,
                "INCOMPLETE",
                json!({"errors": [error.to_string()]}),
            );
        }
    };
    let started_at = evidence::now();
    let mut result = Run::default();
    let mut host = None;
    if args.qualify {
        let schema = match oracle::oracle_schema() {
            Ok(schema) => schema,
            Err(error) => {
                return evidence::summary(
                    &args.report_dir,
                    &id,
                    "INCOMPLETE",
                    json!({"errors": [error.message]}),
                );
            }
        };
        let verifier = host.insert(HostVerifier::start(args.classic_edge.as_deref()).await);
        let bound = verifier.bind_targets(
            &args.bank_url,
            &args.metrics_url,
            &env::var("SALTATION_DB_CONNECT").unwrap_or_default(),
            &schema,
            args.revision.as_deref().unwrap_or_default(),
        );
        if !bound || !verifier.incomplete.is_empty() || !verifier.violations.is_empty() {
            let audit = verifier.finish().await;
            let failed = audit["violations"]
                .as_array()
                .is_some_and(|items| !items.is_empty());
            return evidence::summary(
                &args.report_dir,
                &id,
                if failed { "FAIL" } else { "INCOMPLETE" },
                json!({ "host": audit, "revision": args.revision }),
            );
        }
    }
    let completed = match exercise(&args, &id, &steps, host.is_some(), &mut result).await {
        Ok(complete) => complete,
        Err(_) => {
            result.errors.push("run could not finish".into());
            false
        }
    };
    if let Some(host) = &mut host {
        result.host = host.finish().await;
        result.errors.extend(host.incomplete.clone());
        result.failures.extend(host.violations.clone());
    }
    let expected = if args.command == "all" { 3 } else { 1 };
    let outcome = run_outcome(args.qualify, completed, &result, expected);
    evidence::summary(
        &args.report_dir,
        &id,
        outcome,
        json!({
            "results": result.reports, "errors": result.errors, "failures": result.failures,
            "host": result.host, "revision": args.revision, "driver_architecture": if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                "arm64"
            } else {
                std::env::consts::ARCH
            },
            "command": args.command, "started_at": started_at, "finished_at": evidence::now(),
        }),
    )
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(code) => ExitCode::from(code),
        Err(_) => {
            eprintln!("saltation-loadtest could not write run evidence");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod live_fixture;

#[cfg(test)]
mod run_tests {
    use super::*;

    #[test]
    fn qualification_outcome_requires_every_proof_and_prioritizes_violations() {
        let mut run = Run {
            reports: vec![json!({}); 3],
            ..Run::default()
        };
        assert_eq!(run_outcome(true, true, &run, 3), "INCOMPLETE");
        run.host = json!({});
        assert_eq!(run_outcome(true, true, &run, 3), "PASS");
        assert_eq!(run_outcome(true, true, &run, 4), "INCOMPLETE");
        assert_eq!(run_outcome(true, false, &run, 3), "INCOMPLETE");
        run.errors
            .push("Oracle N-5 requires the final scenario daily close".into());
        assert_eq!(run_outcome(true, true, &run, 3), "INCOMPLETE");
        run.failures.push("N-2".into());
        assert_eq!(run_outcome(true, false, &run, 3), "FAIL");
        assert_eq!(run_outcome(false, true, &run, 3), "EXPLORATORY");
        assert_eq!(run_outcome(false, false, &run, 3), "INCOMPLETE");
    }

    #[test]
    fn a_failed_close_read_keeps_the_prior_pending_close_diagnostics() {
        let mut scenario = Scenario {
            name: "n3",
            data: json!({ "n5": {
                "pending_daily_close": ["2026-11-30"],
                "observed_counters": {"duplicate_movements": 0},
            }}),
            verdict: Verdict {
                scenario: "N-3",
                complete: true,
                checks: vec![],
            },
        };
        let mut failures = vec![];
        scenario.oracle_gap(
            oracle::Incomplete {
                message: "Oracle N-5 daily-close read failed".into(),
                diagnostics: json!({}),
            },
            &mut failures,
        );
        assert!(!scenario.verdict.complete);
        assert!(failures.is_empty());
        assert_eq!(scenario.data["n5"]["pending_daily_close"][0], "2026-11-30");
        assert_eq!(
            scenario.data["n5"]["observed_counters"]["duplicate_movements"],
            0
        );
        assert_eq!(
            scenario.verdict.checks[0].detail,
            "Oracle N-5 daily-close read failed"
        );
    }
}
