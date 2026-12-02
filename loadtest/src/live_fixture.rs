use std::{env, fs, path::Path};

use anyhow::{Result, ensure};
use clap::Parser;
use serde_json::{Value, json};

use super::{
    Args, OracleVerifier, run_scenario,
    workload::{self, Client},
};

async fn set_clock(http: &reqwest::Client, base_url: &str, clock: &str) -> Result<()> {
    http.post(format!("{base_url}/internal/v1/clock/set"))
        .header("X-Sim-Token", env::var("SALTATION_SIM_TOKEN")?)
        .header("X-Internal-Token", env::var("SALTATION_INTERNAL_TOKEN")?)
        .json(&json!({"business_time": clock}))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires an isolated Bank and Oracle fixture"]
async fn live_oracle_parity() -> Result<()> {
    let bank = env::var("SALTATION_BANK_URL")?;
    let metrics = env::var("SALTATION_METRICS_URL")?;
    let day = env::var("BENCH_CLOCK")?;
    let close = env::var("BENCH_CLOSE")?;
    let tag = env::var("BENCH_TAG")?.parse::<u64>()?;
    let output = env::var("BENCH_PROOF")?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    set_clock(&http, &bank, &day).await?;
    let client = Client::new(&bank, &metrics)?;
    let actors = workload::prepare_actors(&client, 201, tag).await?;
    let mut oracle = OracleVerifier::start(
        &actors
            .iter()
            .map(|actor| actor.account_no.clone())
            .collect::<Vec<_>>(),
    )
    .await?;
    let args = Args::try_parse_from([
        "saltation-loadtest",
        "--senders",
        "201",
        "--steps",
        "200",
        "--duration",
        "180",
        "n3",
    ])?;
    let (scenario, attempts, failed) = run_scenario(
        &args,
        &client,
        &actors,
        "n3",
        args.duration(180.0),
        &args.steps()?,
    )
    .await?;
    ensure!(!failed, "the N-3 window did not finish");
    let window = &scenario.data["windows"][0];
    let server = &window["server"];
    let errors = attempts.iter().filter(|attempt| !attempt.succeeded).count();
    let staged = oracle.verify(&attempts).await;
    let mut row = json!({"window": window, "server": server, "errors": errors});
    match staged {
        Ok(proof) => row["oracle"] = proof,
        Err(error) => {
            row["open_proof"] = error.diagnostics;
            fs::write(&output, serde_json::to_vec(&row)?)?;
            ensure!(
                row["open_proof"]["pending_daily_close"]
                    .as_array()
                    .is_some_and(|dates| !dates.is_empty()),
                "{}",
                error.message
            );
            set_clock(&http, &bank, &close).await?;
            row["oracle"] = oracle.verify_daily_close().await?;
        }
    }
    fs::write(Path::new(&output), serde_json::to_vec(&row)?)?;
    for name in [
        "daily_close_mismatches",
        "duplicate_movements",
        "f21_violations",
    ] {
        assert_eq!(row["oracle"][name], Value::from(0));
    }
    assert_eq!(window["expected"], 36_000);
    assert_eq!(window["total_sent"], window["expected"]);
    assert_eq!(window["missed"], 0);
    assert_eq!(window["late"], 0);
    let (Some(server_count), Some(sent)) = (
        server["transfer_count"].as_u64(),
        window["total_sent"].as_u64(),
    ) else {
        anyhow::bail!("missing server transfer coverage");
    };
    let statuses = window["status_counts"]
        .as_object()
        .expect("client status counts");
    let received = sent - statuses.get("0").and_then(Value::as_u64).unwrap_or(0);
    assert!((received..=sent).contains(&server_count));
    let observed = server["status_counts"]
        .as_object()
        .expect("server status counts");
    assert_eq!(
        observed.values().filter_map(Value::as_u64).sum::<u64>(),
        server_count
    );
    assert!(statuses.iter().all(|(status, count)| {
        status == "0"
            || observed
                .get(status)
                .and_then(Value::as_u64)
                .zip(count.as_u64())
                .is_some_and(|(actual, expected)| actual >= expected)
    }));
    Ok(())
}
