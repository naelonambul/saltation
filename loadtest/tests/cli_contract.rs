use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;
use uuid::Uuid;

const BINARY: &str = env!("CARGO_BIN_EXE_saltation-loadtest");

struct Reports(PathBuf);

impl Reports {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("saltation-cli-contract-{}", Uuid::new_v4())))
    }

    fn read_summary(&self) -> Value {
        let path = fs::read_dir(&self.0)
            .unwrap()
            .map(Result::unwrap)
            .map(|entry| entry.path())
            .find(|path| path.to_string_lossy().ends_with("-summary.json"))
            .unwrap();
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }
}

impl Drop for Reports {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn help_preserves_commands_and_options() {
    let output = Command::new(BINARY).arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for option in [
        "--bank-url",
        "--metrics-url",
        "--report-dir",
        "--revision",
        "--wait-close",
        "--senders",
        "--qualify",
        "--smoke",
        "--duration",
        "--tps",
        "--steps",
        "n1",
        "n2",
        "n3",
        "all",
    ] {
        assert!(help.contains(option), "{option} is absent from help");
    }
}

fn command(report_dir: &Path) -> Command {
    let mut command = Command::new(BINARY);
    command
        .arg("--report-dir")
        .arg(report_dir)
        .env_remove("SALTATION_VERIFY_PROJECT")
        .env_remove("SALTATION_VERIFY_REVISION");
    command
}

#[test]
fn rejects_incomplete_qualification_before_contacting_bank() {
    for args in [
        vec!["--qualify", "n1"],
        vec!["all", "--smoke", "--qualify"],
        vec!["n3", "--steps", ""],
        vec!["n1", "--duration", "-1"],
        vec!["n3", "--steps", "200,0"],
    ] {
        let reports = Reports::new();
        let output = command(&reports.0).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let summary = reports.read_summary();
        assert_eq!(summary["outcome"], "INCOMPLETE");
        assert_eq!(summary["passed"], false);
        assert!(!summary["errors"].as_array().unwrap().is_empty());
    }
}

#[test]
fn missing_host_evidence_cannot_qualify() {
    let reports = Reports::new();
    let output = command(&reports.0)
        .args(["all", "--qualify", "--revision", &"a".repeat(40)])
        .env(
            "SALTATION_VERIFY_DOCKER_SOCKET",
            reports.0.join("missing.sock"),
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let summary = reports.read_summary();
    assert_eq!(summary["outcome"], "INCOMPLETE");
    assert!(!summary["host"]["incomplete"].as_array().unwrap().is_empty());
}
