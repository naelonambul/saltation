use std::ffi::OsString;

use anyhow::{Context, Result, anyhow};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use super::cli::Command;

const MONGO_CREDENTIAL: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub struct Settings {
    pub bank_url: String,
    pub truth_uri: Option<String>,
    pub seed: i64,
}

impl Settings {
    pub fn from_env(command: &Command) -> Result<Self> {
        Self::from_lookup(command, |name| std::env::var_os(name))
    }

    pub fn from_lookup(
        command: &Command,
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self> {
        let get = |name: &str| -> Result<Option<String>> {
            lookup(name)
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| anyhow!("invalid UTF-8 in {name}"))
                })
                .transpose()
        };
        let bank_url = get("SALTATION_BANK_URL")?.unwrap_or_else(|| "http://bank:8080".into());
        let truth_uri = command
            .needs_truth()
            .then(|| {
                if let Some(uri) = get("MONGO_TRUTH_URI")?.filter(|uri| !uri.is_empty()) {
                    return Ok::<_, anyhow::Error>(uri);
                }
                let required = |name: &str| get(name)?.ok_or_else(|| anyhow!("missing {name}"));
                let user = required("MONGO_USER")?;
                let password = required("MONGO_PASSWORD")?;
                let host = required("MONGO_HOST")?;
                let database = get("MONGO_DB")?.unwrap_or_else(|| "truth".into());
                let user = utf8_percent_encode(&user, MONGO_CREDENTIAL);
                let password = utf8_percent_encode(&password, MONGO_CREDENTIAL);
                Ok(format!("mongodb://{user}:{password}@{host}/{database}"))
            })
            .transpose()?;
        let seed = get("SALTATION_GEN_SEED")?
            .map(|seed| seed.trim().parse().context("invalid SALTATION_GEN_SEED"))
            .transpose()?
            .unwrap_or(20_261_112);
        Ok(Self {
            bank_url,
            truth_uri,
            seed,
        })
    }
}
