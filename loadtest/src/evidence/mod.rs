mod metrics;
mod verdict;

use std::{fs, path::Path};

use anyhow::Result;
use chrono::Utc;
use serde_json::{Value, json};

pub(crate) use metrics::{Server, pool_occupancy, summarize};
pub(crate) use verdict::{N3_STEPS, Verdict, evaluate};

pub(crate) fn now() -> String {
    Utc::now().to_rfc3339()
}

pub(crate) fn report(
    dir: &Path,
    id: &str,
    name: &str,
    data: &Value,
    verdict: &Verdict,
    exploratory: bool,
) -> Result<Value> {
    fs::create_dir_all(dir)?;
    let base = format!("{id}-{name}");
    let json_path = dir.join(format!("{base}.json"));
    let md_path = dir.join(format!("{base}.md"));
    let outcome = if exploratory {
        "EXPLORATORY"
    } else if !verdict.complete {
        "INCOMPLETE"
    } else if verdict.passed() {
        "PASS"
    } else {
        "FAIL"
    };
    let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let doc = json!({
        "timestamp_utc": timestamp, "scenario": name, "outcome": outcome,
        "passed": (!exploratory).then(|| verdict.passed()), "checks": verdict.checks, "data": data,
    });
    fs::write(
        &json_path,
        format!("{}\n", serde_json::to_string_pretty(&doc)?),
    )?;
    let mut markdown = format!(
        "# Saltation Load Test Evidence: {name}\n\n- **Timestamp (UTC)**: {timestamp}\n- **Verdict**: {outcome}\n\n## Checks\n\n| Check | Status | Detail |\n| --- | --- | --- |\n"
    );
    for check in &verdict.checks {
        let status = if exploratory {
            "observed"
        } else if check.passed {
            "met"
        } else {
            "unmet"
        };
        markdown.push_str(&format!(
            "| {} | {status} | {} |\n",
            check.name, check.detail
        ));
    }
    markdown.push_str("\n> OTN notice: Do not commit this file or copy measured Oracle timings into public text.\n");
    fs::write(&md_path, markdown)?;
    Ok(json!({"scenario": verdict.scenario, "json": json_path, "report": md_path}))
}

pub(crate) fn summary(dir: &Path, id: &str, outcome: &str, mut data: Value) -> Result<u8> {
    fs::create_dir_all(dir)?;
    data["run_id"] = json!(id);
    data["outcome"] = json!(outcome);
    data["passed"] = json!((outcome != "EXPLORATORY").then_some(outcome == "PASS"));
    let path = dir.join(format!("{id}-summary.json"));
    fs::write(&path, format!("{}\n", serde_json::to_string_pretty(&data)?))?;
    println!(
        "{}",
        json!({"run_id": id, "outcome": outcome, "summary": path})
    );
    Ok(match outcome {
        "PASS" | "EXPLORATORY" => 0,
        "FAIL" => 1,
        _ => 2,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_scenario_reports_keep_the_exit_and_evidence_contract() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("saltation-evidence-{}", uuid::Uuid::new_v4()));
        for (id, outcome, code, passed) in [
            ("finished", "PASS", 0, json!(true)),
            ("violation", "FAIL", 1, json!(false)),
            ("missing", "INCOMPLETE", 2, json!(false)),
            ("smoke", "EXPLORATORY", 0, Value::Null),
        ] {
            let mut verdict = Verdict {
                scenario: "N-3",
                complete: outcome != "INCOMPLETE",
                checks: vec![],
            };
            verdict.check(
                "threshold",
                matches!(outcome, "PASS" | "EXPLORATORY"),
                "observed",
            );
            let data = json!({"windows": [{"dispatch": [[0, 0.0]], "status_counts": {"200": 1}}]});
            let paths = report(&dir, id, "n3", &data, &verdict, outcome == "EXPLORATORY")?;
            let scenario: Value =
                serde_json::from_slice(&fs::read(paths["json"].as_str().unwrap())?)?;
            assert_eq!(paths["scenario"], "N-3");
            assert_eq!(scenario["scenario"], "n3");
            assert_eq!(scenario["checks"][0]["name"], "threshold");
            assert_eq!(scenario["outcome"], outcome);
            assert_eq!(scenario["passed"], passed);
            assert_eq!(scenario["data"], data);
            assert!(Path::new(paths["report"].as_str().unwrap()).is_file());

            assert_eq!(
                summary(&dir, id, outcome, json!({"results": [paths]}))?,
                code
            );
            let summary: Value =
                serde_json::from_slice(&fs::read(dir.join(format!("{id}-summary.json")))?)?;
            assert_eq!(summary["run_id"], id);
            assert_eq!(summary["outcome"], outcome);
            assert_eq!(summary["passed"], passed);
        }
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
