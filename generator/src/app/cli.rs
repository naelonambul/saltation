use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime};
use clap::{Args, Parser, Subcommand, error::ErrorKind};
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(
    name = "saltation-gen",
    disable_help_subcommand = true,
    infer_long_args = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    pub fn from_args() -> Self {
        match parse_from(std::env::args()) {
            Ok(command) => Self { command },
            Err(error) => {
                let _ = error.print();
                std::process::exit(exit_code(&error));
            }
        }
    }
}

#[derive(Debug, Serialize, Subcommand)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum Command {
    Seed {
        #[arg(long, allow_negative_numbers = true)]
        customers: i64,
        #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
        start: i64,
    },
    RunNormal {
        #[arg(long, allow_negative_numbers = true)]
        minutes: f64,
        #[arg(long, default_value_t = 5.0, allow_negative_numbers = true)]
        rate: f64,
    },
    SeedParties {
        #[arg(long, allow_negative_numbers = true)]
        counterparties: i64,
    },
    SeedTerminals,
    AtmSmoke,
    #[command(hide = true)]
    SeedCardFixture,
    #[command(hide = true)]
    SeedBehaviorFixture,
    GeneratorMydata {
        #[arg(long)]
        run_id: String,
        #[arg(long, default_value_t = 2)]
        normal_count: u32,
        #[arg(long, default_value_t = 1)]
        fraud_cycles: u32,
        #[arg(long, value_name = "OWNER")]
        recover_exited_owner: Option<String>,
    },
    GeneratorBc {
        #[arg(long)]
        run_id: String,
        #[arg(long)]
        sender_account: String,
        #[arg(long)]
        receiver_account: String,
        #[arg(long, allow_negative_numbers = true)]
        transfer_amount: i64,
        #[arg(long, allow_negative_numbers = true)]
        withdraw_amount: i64,
        #[arg(long, value_name = "OWNER")]
        recover_exited_owner: Option<String>,
    },
    GeneratorCards(Fixture),
    GeneratorBehavior(Fixture),
    RunBackfill(Stage6),
    RunLive(Stage6),
    RunBackfillLive(Stage6),
    Clock {
        #[command(subcommand)]
        #[serde(flatten)]
        clock_command: Clock,
    },
}

impl Command {
    pub fn needs_truth(&self) -> bool {
        !matches!(
            self,
            Self::SeedParties { .. } | Self::SeedTerminals | Self::Clock { .. }
        )
    }
}

#[derive(Debug, Args, Serialize)]
pub struct Fixture {
    #[arg(long)]
    pub run_id: String,
    #[arg(long, value_parser = parse_date)]
    pub date: NaiveDate,
    #[arg(long, value_name = "OWNER")]
    pub recover_exited_owner: Option<String>,
}

#[derive(Debug, Args, Serialize)]
pub struct Stage6 {
    #[arg(long)]
    pub run_id: String,
    #[arg(long, value_parser = parse_date)]
    pub first: NaiveDate,
    #[arg(long, default_value_t = 365, allow_negative_numbers = true)]
    pub days: i64,
    #[arg(long, value_parser = parse_datetime)]
    pub live_at: Option<LiveAt>,
    #[arg(long, default_value_t = 86_400, allow_negative_numbers = true)]
    pub live_seconds: i64,
    #[arg(long, default_value_t = 20_000, allow_negative_numbers = true)]
    pub customers: i64,
    #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
    pub start: i64,
    #[arg(long, default_value_t = 20, allow_negative_numbers = true)]
    pub amplification: i64,
    #[arg(long, value_parser = parse_quotas)]
    pub annual_quotas: Option<BTreeMap<String, u64>>,
    #[arg(long, value_parser = parse_quotas)]
    pub live_quotas: Option<BTreeMap<String, u64>>,
    #[arg(long, overrides_with = "no_normal")]
    pub normal: bool,
    #[arg(long, overrides_with = "normal")]
    #[serde(skip)]
    no_normal: bool,
    #[arg(long, default_value_t = 8, allow_negative_numbers = true)]
    pub workers: i64,
    #[arg(long, default_value_t = 60, allow_negative_numbers = true)]
    pub bucket_seconds: i64,
    #[arg(long)]
    pub resume: bool,
    #[arg(long, value_name = "OWNER")]
    pub recover_exited_owner: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum LiveAt {
    Zoned(DateTime<FixedOffset>),
    Local(NaiveDateTime),
}

#[derive(Debug, Serialize, Subcommand)]
#[serde(tag = "clock_command", rename_all = "kebab-case")]
pub enum Clock {
    Show,
    Set {
        business_time: String,
    },
    Advance {
        #[arg(allow_negative_numbers = true)]
        seconds: i64,
    },
    Live,
}

fn parse_date(value: &str) -> Result<NaiveDate, String> {
    for format in ["%Y-%m-%d", "%Y%m%d", "%G-W%V-%u", "%GW%V%u"] {
        if let Ok(date) = NaiveDate::parse_from_str(value, format)
            && date.format(format).to_string() == value
            && date.year_ce().0
            && date.year_ce().1 < 10_000
        {
            return Ok(date);
        }
    }
    for (format, weekday, complete) in [("%G-W%V", "-1", "%G-W%V-%u"), ("%GW%V", "1", "%GW%V%u")] {
        if let Ok(date) = NaiveDate::parse_from_str(&format!("{value}{weekday}"), complete)
            && date.format(format).to_string() == value
        {
            return Ok(date);
        }
    }
    Err(format!("invalid ISO date: {value}"))
}

fn parse_datetime(value: &str) -> Result<LiveAt, String> {
    let timezone = ["%:z", "%z"];
    let local = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dT%H",
        "%Y%m%dT%H%M%S%.f",
        "%Y%m%dT%H%M",
        "%Y%m%dT%H",
    ];
    let value = value.replace(' ', "T");
    if let Ok(time) = DateTime::parse_from_rfc3339(&value) {
        return Ok(LiveAt::Zoned(time));
    }
    let offset = value.strip_suffix('Z').map(|time| format!("{time}+0000"));
    for format in local {
        for zone in timezone {
            if let Ok(time) = DateTime::parse_from_str(
                offset.as_deref().unwrap_or(&value),
                &format!("{format}{zone}"),
            ) {
                return Ok(LiveAt::Zoned(time));
            }
        }
        if let Ok(time) = NaiveDateTime::parse_from_str(&value, format) {
            return Ok(LiveAt::Local(time));
        }
    }
    if let Ok(date) = parse_date(&value) {
        return Ok(LiveAt::Local(date.and_time(chrono::NaiveTime::MIN)));
    }
    Err(format!("invalid ISO datetime: {value}"))
}

fn parse_quotas(value: &str) -> Result<BTreeMap<String, u64>, String> {
    serde_json::from_str::<BTreeMap<String, u64>>(value)
        .map_err(|_| "quotas must be a JSON object with nonnegative integer counts".into())
}

pub fn parse_from(args: impl IntoIterator<Item = String>) -> Result<Command, clap::Error> {
    Cli::try_parse_from(args).map(|mut cli| {
        if let Command::RunBackfill(options)
        | Command::RunBackfillLive(options)
        | Command::RunLive(options) = &mut cli.command
        {
            options.normal = !options.no_normal;
        }
        cli.command
    })
}

pub fn exit_code(error: &clap::Error) -> i32 {
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
        _ => 2,
    }
}
