use super::{
    docker::{self, BANK, ID, NAME, ORACLE, ORACLE_USER, REVISION},
    gap,
};
use regex::Regex;
use serde_json::{Value, json};
use std::{ffi::OsStr, net::Ipv4Addr, sync::LazyLock};

static HTTP_TARGET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Ahttp://([0-9.]{7,15}):([0-9]{1,5})/?\z").unwrap());
static ORACLE_TARGET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A([0-9.]{7,15}):([0-9]{1,5})/([A-Za-z][A-Za-z0-9_.-]{0,127})\z").unwrap()
});

#[derive(PartialEq, Eq)]
enum AddressMode {
    Loopback,
    Classic {
        bank_internal: Ipv4Addr,
        bank_obs: Ipv4Addr,
        oracle_data: Ipv4Addr,
    },
}

#[derive(PartialEq, Eq)]
pub(super) struct Targets {
    address_mode: AddressMode,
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
        Self::parse_for_mode(bank, metrics, oracle, user, revision, shape, false)
    }

    pub(super) fn parse_classic(
        bank: &str,
        metrics: &str,
        oracle: &str,
        user: &str,
        revision: &str,
        shape: Option<&OsStr>,
    ) -> Result<Self, &'static str> {
        Self::parse_for_mode(bank, metrics, oracle, user, revision, shape, true)
    }

    fn parse_for_mode(
        bank: &str,
        metrics: &str,
        oracle: &str,
        user: &str,
        revision: &str,
        shape: Option<&OsStr>,
        classic: bool,
    ) -> Result<Self, &'static str> {
        let invalid_address = if classic {
            "Classic qualification requires numeric RFC1918 IPv4 HTTP origins and an RFC1918 IPv4 Oracle Easy Connect DSN."
        } else {
            "Qualification requires numeric IPv4 loopback origins and a loopback Oracle Easy Connect DSN."
        };
        let (Some(bank), Some(metrics), Some(oracle)) = (
            HTTP_TARGET.captures(bank),
            HTTP_TARGET.captures(metrics),
            ORACLE_TARGET.captures(oracle),
        ) else {
            return Err(invalid_address);
        };
        let address = |text: &str| {
            text.parse::<Ipv4Addr>().ok().filter(|address| {
                if classic {
                    address.is_private()
                } else {
                    *address == Ipv4Addr::LOCALHOST
                }
            })
        };
        let bank_address = address(&bank[1]).ok_or(invalid_address)?;
        let metrics_address = address(&metrics[1]).ok_or(invalid_address)?;
        let oracle_address = address(&oracle[1]).ok_or(invalid_address)?;
        let invalid_port = "Qualification target ports are invalid or ambiguous.";
        let bank_port = docker::port(&bank[2]).ok_or(invalid_port)?;
        let metrics_port = docker::port(&metrics[2]).ok_or(invalid_port)?;
        let oracle_port = docker::port(&oracle[2]).ok_or(invalid_port)?;
        let bank_endpoint = (bank_address, bank_port);
        let metrics_endpoint = (metrics_address, metrics_port);
        let oracle_endpoint = (oracle_address, oracle_port);
        if bank_endpoint == metrics_endpoint
            || bank_endpoint == oracle_endpoint
            || metrics_endpoint == oracle_endpoint
        {
            return Err(invalid_port);
        }
        let address_mode = if classic {
            if oracle_port != 1521 {
                return Err("Classic qualification requires Oracle listener port 1521.");
            }
            AddressMode::Classic {
                bank_internal: bank_address,
                bank_obs: metrics_address,
                oracle_data: oracle_address,
            }
        } else {
            AddressMode::Loopback
        };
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
            address_mode,
            bank: bank_port,
            metrics: metrics_port,
            oracle: oracle_port,
            service: oracle[3].to_ascii_uppercase(),
            user: user.to_ascii_uppercase(),
            revision: revision.to_owned(),
            shape,
        })
    }

    fn listener_evidence(
        &self,
        snapshot: &Value,
        bank: &Value,
        oracle: &Value,
    ) -> Result<Value, &'static str> {
        let bank_listener = &bank["listeners"]["bank"];
        let metrics_listener = &bank["listeners"]["metrics"];
        let network = &snapshot["oracle_data_network_id"];
        let mut evidence = json!({
            "bank_id": bank["id"], "bank_image_revision": bank["image_revision"], "expected_revision": self.revision,
            "oracle_id": oracle["id"], "oracle_data_network_id": network, "bank_network_ids": bank["network_ids"],
            "oracle_service": self.service, "bank_host_port": self.bank, "metrics_host_port": self.metrics,
            "oracle_host_port": self.oracle,
        });
        match self.address_mode {
            AddressMode::Loopback => {
                let ports = [
                    (bank, bank_listener.as_u64(), self.bank),
                    (bank, metrics_listener.as_u64(), self.metrics),
                    (oracle, Some(1521), self.oracle),
                ];
                if bank_listener == metrics_listener
                    || ports.iter().any(|(record, private, public)| {
                        private.is_none_or(|private| {
                            record["loopback_tcp_ports"][format!("{private}/tcp")]
                                .as_array()
                                .is_none_or(|ports| !ports.contains(&json!(public)))
                        })
                    })
                {
                    return Err(
                        "qualification target is not published by its inspected listener on loopback.",
                    );
                }
            }
            AddressMode::Classic {
                bank_internal,
                bank_obs,
                oracle_data,
            } => {
                let endpoints = &snapshot["classic_endpoints"];
                let internal_id = &endpoints["bank_internal_network_id"];
                let obs_id = &endpoints["bank_obs_network_id"];
                let attached = |record: &Value, id: &Value| {
                    record["network_ids"]
                        .as_array()
                        .is_some_and(|ids| ids.contains(id))
                };
                if endpoints["bank_internal_ip"] != bank_internal.to_string()
                    || endpoints["bank_obs_ip"] != bank_obs.to_string()
                    || endpoints["oracle_data_ip"] != oracle_data.to_string()
                    || [internal_id, obs_id, network]
                        .iter()
                        .any(|id| docker::matching(id, &ID).is_none())
                    || internal_id == obs_id
                    || internal_id == network
                    || obs_id == network
                    || !attached(bank, internal_id)
                    || !attached(bank, obs_id)
                    || !attached(bank, network)
                    || !attached(oracle, network)
                {
                    return Err(
                        "classic qualification target does not match its inspected network interface.",
                    );
                }
                if bank_listener.as_u64() != Some(u64::from(self.bank))
                    || metrics_listener.as_u64() != Some(u64::from(self.metrics))
                {
                    return Err(
                        "classic qualification target does not match its inspected listener port.",
                    );
                }
                evidence["classic_endpoints"] = json!({
                    "bank_internal_ip": endpoints["bank_internal_ip"],
                    "bank_internal_network_id": internal_id,
                    "bank_obs_ip": endpoints["bank_obs_ip"],
                    "bank_obs_network_id": obs_id,
                    "oracle_data_ip": endpoints["oracle_data_ip"],
                });
            }
        }
        Ok(evidence)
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
            match targets.listener_evidence(snapshot, bank, oracle) {
                Ok(evidence) if self.evidence.is_null() => {
                    self.evidence = evidence;
                    return true;
                }
                Ok(evidence) if self.evidence == evidence => return true,
                Ok(_) => "inspected qualification target linkage changed.",
                Err(problem) => problem,
            }
        };
        gap(incomplete, format!("{phase}: {problem}"));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REV: &str = "0123456789012345678901234567890123456789";
    const BANK_URL: &str = "http://10.1.0.2:8080";
    const METRICS_URL: &str = "http://10.2.0.2:8080/";
    const ORACLE_DSN: &str = "10.3.0.2:1521/freepdb1";

    fn classic(bank: &str, metrics: &str, oracle: &str) -> Result<Targets, &'static str> {
        Targets::parse_classic(bank, metrics, oracle, "bank_user", REV, None)
    }

    fn snapshot() -> Value {
        let internal = "a".repeat(64);
        let obs = "b".repeat(64);
        let data = "c".repeat(64);
        json!({
            "containers": {
                (BANK): {
                    "id": "bank-container", "image_revision": REV,
                    "container_revision_label_valid": true,
                    "oracle_user": "BANK_USER", "oracle_service": "FREEPDB1",
                    "listeners": { "bank": 8080, "metrics": 8080 },
                    "network_ids": [internal, obs, data],
                },
                (ORACLE): { "id": "oracle-container", "network_ids": [data] },
            },
            "oracle_data_network_id": data,
            "classic_endpoints": {
                "bank_internal_ip": "10.1.0.2", "bank_internal_network_id": internal,
                "bank_obs_ip": "10.2.0.2", "bank_obs_network_id": obs,
                "oracle_data_ip": "10.3.0.2",
            },
        })
    }

    #[test]
    fn classic_parser_requires_distinct_private_endpoints() {
        assert!(classic(BANK_URL, METRICS_URL, ORACLE_DSN).is_ok());
        assert!(
            classic(
                "http://172.16.0.2:8080",
                "http://192.168.0.2:8080",
                ORACLE_DSN
            )
            .is_ok()
        );
        for bank in [
            "http://127.0.0.1:8080",
            "http://169.254.0.2:8080",
            "http://100.64.0.2:8080",
            "http://172.32.0.2:8080",
            "http://[::ffff:10.1.0.2]:8080",
            "http://bank:8080",
            "http://10.1.2:8080",
            "http://010.1.0.2:8080",
            "https://10.1.0.2:8080",
            "http://proxy@10.1.0.2:8080",
            "http://10.1.0.2:8080/generator",
            "http://10.1.0.2:8080?proxy=1",
            "http://10.1.0.2:8080/#fragment",
        ] {
            assert!(classic(bank, METRICS_URL, ORACLE_DSN).is_err(), "{bank}");
        }
        for oracle in [
            "127.0.0.1:1521/freepdb1",
            "oracle:1521/freepdb1",
            "10.3.0.2:1522/freepdb1",
            "10.3.0.2:1521/freepdb1?proxy=1",
            "10.3.0.2:1521/freepdb1/extra",
        ] {
            assert!(classic(BANK_URL, METRICS_URL, oracle).is_err(), "{oracle}");
        }
        assert!(classic(BANK_URL, BANK_URL, ORACLE_DSN).is_err());
        assert!(classic(BANK_URL, "http://10.3.0.2:1521", ORACLE_DSN).is_err());
    }

    #[test]
    fn classic_binding_records_private_evidence_and_rejects_linkage_changes() {
        let mut binding = Binding {
            targets: Some(classic(BANK_URL, METRICS_URL, ORACLE_DSN).unwrap()),
            ..Default::default()
        };
        let mut snapshot = snapshot();
        let mut gaps = Vec::new();
        assert!(binding.validate(&snapshot, "start", &mut gaps));
        assert_eq!(
            binding.evidence["classic_endpoints"],
            snapshot["classic_endpoints"]
        );
        assert_eq!(
            binding.evidence["oracle_data_network_id"],
            snapshot["oracle_data_network_id"]
        );
        assert_eq!(binding.evidence["bank_host_port"], 8080);
        assert_eq!(binding.evidence["metrics_host_port"], 8080);
        assert_eq!(binding.evidence["oracle_host_port"], 1521);
        assert!(binding.validate(&snapshot, "sample", &mut gaps));
        assert!(gaps.is_empty());

        let original_evidence = binding.evidence.clone();
        let mut changed_address = snapshot.clone();
        changed_address["classic_endpoints"]["bank_obs_ip"] = json!("10.2.0.9");
        assert!(!binding.validate(&changed_address, "sample", &mut gaps));

        let new_obs_id = "d".repeat(64);
        snapshot["classic_endpoints"]["bank_obs_network_id"] = json!(new_obs_id);
        snapshot["containers"][BANK]["network_ids"][1] = json!(new_obs_id);
        assert!(!binding.validate(&snapshot, "end", &mut gaps));
        assert!(gaps.iter().any(|gap| gap.contains("linkage changed")));
        assert_eq!(binding.evidence, original_evidence);
    }

    #[test]
    fn classic_binding_rejects_decoys_and_wrong_listeners() {
        let snapshot = snapshot();
        for (bank, metrics, oracle) in [
            (METRICS_URL, BANK_URL, ORACLE_DSN),
            ("http://10.1.0.9:8080", METRICS_URL, ORACLE_DSN),
            (BANK_URL, "http://10.2.0.9:8080", ORACLE_DSN),
            (BANK_URL, METRICS_URL, "10.3.0.9:1521/freepdb1"),
            ("http://10.1.0.2:8082", METRICS_URL, ORACLE_DSN),
            (BANK_URL, "http://10.2.0.2:8082", ORACLE_DSN),
        ] {
            let mut binding = Binding {
                targets: Some(classic(bank, metrics, oracle).unwrap()),
                ..Default::default()
            };
            assert!(
                !binding.validate(&snapshot, "start", &mut Vec::new()),
                "{bank}, {metrics}, {oracle}"
            );
            assert!(binding.evidence.is_null());
        }
    }

    #[test]
    fn classic_binding_checks_inspected_networks_revision_and_schema() {
        let mut binding = Binding {
            targets: Some(classic(BANK_URL, METRICS_URL, ORACLE_DSN).unwrap()),
            ..Default::default()
        };
        let mut detached_obs = snapshot();
        detached_obs["classic_endpoints"]["bank_obs_network_id"] = json!("d".repeat(64));
        let mut detached_oracle = snapshot();
        detached_oracle["containers"][ORACLE]["network_ids"] = json!([]);
        let mut wrong_revision = snapshot();
        wrong_revision["containers"][BANK]["image_revision"] = json!("f".repeat(40));
        let mut wrong_schema = snapshot();
        wrong_schema["containers"][BANK]["oracle_user"] = json!("OTHER_SCHEMA");
        for snapshot in [detached_obs, detached_oracle, wrong_revision, wrong_schema] {
            assert!(!binding.validate(&snapshot, "start", &mut Vec::new()));
            assert!(binding.evidence.is_null());
        }
    }
}
