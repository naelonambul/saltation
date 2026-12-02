use saltation_gen::app::cli::{exit_code, parse_from};
use serde_json::{Value, from_str, to_value};

const REFERENCE: &str = include_str!("fixtures/python_reference.json");

fn parse(args: &[&str]) -> Result<saltation_gen::app::cli::Command, clap::Error> {
    parse_from(
        std::iter::once("saltation-gen")
            .chain(args.iter().copied())
            .map(str::to_owned),
    )
}

#[test]
fn python_namespace_vectors() {
    let fixture: Value = from_str(REFERENCE).unwrap();
    assert_eq!(
        fixture["baseline_revision"],
        "0a4bdf195e88f00976673856e7c39dc99de701af"
    );
    for case in fixture["cli"].as_array().unwrap() {
        let args: Vec<_> = case["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let actual = to_value(parse(&args).unwrap()).unwrap();
        assert_eq!(actual, case["parsed"], "{args:?}");
    }
}

#[test]
fn usage_errors_and_help_exit_codes() {
    for args in [
        &[][..],
        &["no-such-command"],
        &["seed"],
        &["clock"],
        &["generator-cards", "--run-id", "x", "--date", "2024-02-30"],
        &[
            "run-backfill",
            "--run-id",
            "x",
            "--first",
            "2024-01-01",
            "--annual-quotas",
            r#"{"A":true}"#,
        ],
        &[
            "run-backfill",
            "--run-id",
            "x",
            "--first",
            "2024-01-01",
            "--annual-quotas",
            r#"{"A":-1}"#,
        ],
        &[
            "run-backfill",
            "--run-id",
            "x",
            "--first",
            "2024-01-01",
            "--annual-quotas",
            "[]",
        ],
    ] {
        assert_eq!(exit_code(&parse(args).unwrap_err()), 2, "{args:?}");
    }
    for args in [&["--help"][..], &["run-backfill", "--help"][..]] {
        assert_eq!(exit_code(&parse(args).unwrap_err()), 0, "{args:?}");
    }
}

#[test]
fn normal_flags_apply_in_argument_order() {
    for (flags, expected) in [
        (["--normal", "--no-normal"], false),
        (["--no-normal", "--normal"], true),
    ] {
        let args = [
            "run-live", "--run-id", "x", "--first", "2024-W01", flags[0], flags[1],
        ];
        let actual = to_value(parse(&args).unwrap()).unwrap();
        assert_eq!(actual["normal"], expected);
        assert_eq!(actual["first"], "2024-01-01");
    }
}

#[test]
fn environment_scope_and_truth_credentials() {
    use saltation_gen::app::settings::Settings;
    let seed = parse(&["seed", "--customers", "1"]).unwrap();
    let bank_only = parse(&["clock", "show"]).unwrap();
    let empty = Settings::from_lookup(&bank_only, |_| None).unwrap();
    assert_eq!(empty.bank_url, "http://bank:8080");
    assert_eq!(empty.seed, 20_261_112);
    assert!(empty.truth_uri.is_none());
    assert!(Settings::from_lookup(&seed, |_| None).is_err());
    let direct = Settings::from_lookup(&seed, |name| {
        (name == "MONGO_TRUTH_URI").then(|| "mongodb://fixture:27017/truth".into())
    })
    .unwrap();
    assert_eq!(
        direct.truth_uri.as_deref(),
        Some("mongodb://fixture:27017/truth")
    );
    let composed = Settings::from_lookup(&seed, |name| {
        let result = match name {
            "MONGO_TRUTH_URI" => "",
            "MONGO_USER" => "some:user",
            "MONGO_PASSWORD" => "test@/값",
            "MONGO_HOST" => "fixture:27017",
            "SALTATION_GEN_SEED" => " 7 ",
            _ => return None,
        };
        Some(result.into())
    })
    .unwrap();
    assert_eq!(
        composed.truth_uri.as_deref(),
        Some("mongodb://some%3Auser:test%40%2F%EA%B0%92@fixture:27017/truth")
    );
    assert_eq!(composed.seed, 7);
}
