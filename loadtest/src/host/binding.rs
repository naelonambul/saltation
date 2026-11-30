use super::{
    docker::{self, BANK, NAME, ORACLE, ORACLE_USER, REVISION},
    gap,
};
use regex::Regex;
use serde_json::{Value, json};
use std::{ffi::OsStr, sync::LazyLock};

static HTTP_TARGET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Ahttp://127\.0\.0\.1:([0-9]{1,5})/?\z").unwrap());
static ORACLE_TARGET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A127\.0\.0\.1:([0-9]{1,5})/([A-Za-z][A-Za-z0-9_.-]{0,127})\z").unwrap()
});

#[derive(PartialEq, Eq)]
pub(super) struct Targets {
    bank: u16,
    metrics: u16,
    oracle: u16,
    service: String,
    user: String,
    revision: String,
    pub(super) shape: Option<String>,
}

impl Targets {
    pub(super) fn parse(
        bank: &str,
        metrics: &str,
        oracle: &str,
        user: &str,
        revision: &str,
        shape: Option<&OsStr>,
    ) -> Result<Self, &'static str> {
        let (Some(bank), Some(metrics), Some(oracle)) = (
            HTTP_TARGET.captures(bank),
            HTTP_TARGET.captures(metrics),
            ORACLE_TARGET.captures(oracle),
        ) else {
            return Err(
                "Qualification requires numeric IPv4 loopback origins and a loopback Oracle Easy Connect DSN.",
            );
        };
        let (Some(bank), Some(metrics), Some(oracle_port)) = (
            docker::port(&bank[1]),
            docker::port(&metrics[1]),
            docker::port(&oracle[1]),
        ) else {
            return Err("Qualification target ports are invalid or ambiguous.");
        };
        if bank == metrics || bank == oracle_port || metrics == oracle_port {
            return Err("Qualification target ports are invalid or ambiguous.");
        }
        if !ORACLE_USER.is_match(user) {
            return Err("Qualification requires the inspected bank's Oracle schema user.");
        }
        if !REVISION.is_match(revision) {
            return Err("Qualification requires a full 40-character Git revision.");
        }
        let shape = shape
            .map(|shape| {
                shape
                    .to_str()
                    .filter(|value| NAME.is_match(value))
                    .map(str::to_owned)
                    .ok_or("Operator-provided OCI shape is invalid.")
            })
            .transpose()?;
        Ok(Self {
            bank,
            metrics,
            oracle: oracle_port,
            service: oracle[2].to_ascii_uppercase(),
            user: user.to_ascii_uppercase(),
            revision: revision.to_owned(),
            shape,
        })
    }
}

#[derive(Default)]
pub(super) struct Binding {
    pub(super) targets: Option<Targets>,
    pub(super) evidence: Value,
}

impl Binding {
    pub(super) fn validate(
        &mut self,
        snapshot: &Value,
        phase: &str,
        incomplete: &mut Vec<String>,
    ) -> bool {
        let Some(targets) = &self.targets else {
            return false;
        };
        let bank = &snapshot["containers"][BANK];
        let oracle = &snapshot["containers"][ORACLE];
        let network = &snapshot["oracle_data_network_id"];
        let problem = if bank.is_null()
            || oracle.is_null()
            || network.is_null()
            || bank["oracle_service"] != targets.service
        {
            "Oracle target is not linked to the inspected bank via Compose DNS."
        } else if bank["image_revision"] != targets.revision
            || bank["container_revision_label_valid"] != true
            || (!bank["container_image_revision"].is_null()
                && bank["container_image_revision"] != targets.revision)
        {
            "inspected bank image revision is missing or does not match qualification."
        } else if bank["oracle_user"] != targets.user {
            "Oracle proof schema user differs from the inspected bank configuration."
        } else {
            let bank_listener = &bank["listeners"]["bank"];
            let metrics_listener = &bank["listeners"]["metrics"];
            let targets_ports = [
                (bank, bank_listener.as_u64(), targets.bank),
                (bank, metrics_listener.as_u64(), targets.metrics),
                (oracle, Some(1521), targets.oracle),
            ];
            if bank_listener == metrics_listener
                || targets_ports.iter().any(|(record, private, public)| {
                    private.is_none_or(|private| {
                        record["loopback_tcp_ports"][format!("{private}/tcp")]
                            .as_array()
                            .is_none_or(|ports| !ports.contains(&json!(public)))
                    })
                })
            {
                "qualification target is not published by its inspected listener on loopback."
            } else {
                let evidence = json!({
                    "bank_id": bank["id"], "bank_image_revision": bank["image_revision"], "expected_revision": targets.revision,
                    "oracle_id": oracle["id"], "oracle_data_network_id": network, "bank_network_ids": bank["network_ids"],
                    "oracle_service": targets.service, "bank_host_port": targets.bank, "metrics_host_port": targets.metrics,
                    "oracle_host_port": targets.oracle,
                });
                if self.evidence.is_null() {
                    self.evidence = evidence;
                    return true;
                }
                if self.evidence == evidence {
                    return true;
                }
                "inspected qualification target linkage changed."
            }
        };
        gap(incomplete, format!("{phase}: {problem}"));
        false
    }
}
