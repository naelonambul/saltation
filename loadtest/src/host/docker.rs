use super::engine;
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use regex::Regex;
use reqwest::Client;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub(super) const CORE: [&str; 8] = [
    "alloy",
    "bank",
    "grafana",
    "loki",
    "mongo",
    "oracle",
    "prometheus",
    "web",
];
const OPTIONAL: [&str; 3] = ["generator", "loadtest", "cloudflared"];
pub(super) const PROJECT_LABEL: &str = "com.docker.compose.project";
pub(super) const SERVICE_LABEL: &str = "com.docker.compose.service";
pub(super) const CONFIG_HASH_LABEL: &str = "com.docker.compose.config-hash";
pub(super) const REVISION_LABEL: &str = "org.opencontainers.image.revision";
pub(super) const NETWORK_LABEL: &str = "com.docker.compose.network";
pub(super) const BANK: &str = "saltation/bank";
pub(super) const ORACLE: &str = "saltation/oracle";
pub(super) const HEALTH: [&str; 4] = ["healthy", "unhealthy", "starting", "none"];

pub(super) static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9_.-]{0,127}\z").unwrap());
pub(super) static PROJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[a-z0-9][a-z0-9_-]*\z").unwrap());
pub(super) static DAEMON_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9:-]{0,127}\z").unwrap());
pub(super) static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[0-9a-f]{64}\z").unwrap());
pub(super) static REVISION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9a-f]{40}\z").unwrap());
pub(super) static ORACLE_USER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[A-Za-z][A-Za-z0-9_$#]{0,127}\z").unwrap());
static IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\Asha256:[0-9a-f]{64}\z").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?(Z|[+-][0-9]{2}:[0-9]{2})\z").unwrap()
});
static ORACLE_INTERNAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Aoracle:1521/([A-Za-z][A-Za-z0-9_.-]{0,127})\z").unwrap());
static PRIVATE_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[0-9]{1,5}/tcp\z").unwrap());

pub(super) type Containers = BTreeMap<String, Value>;

pub(super) fn matching<'a>(value: &'a Value, pattern: &Regex) -> Option<&'a str> {
    value.as_str().filter(|text| pattern.is_match(text))
}

pub(super) fn timestamp(value: &Value) -> Result<i128> {
    let text = matching(value, &TIMESTAMP).context("invalid Docker timestamp")?;
    let stamp = DateTime::parse_from_rfc3339(text)?;
    ensure!(stamp.timestamp_subsec_nanos() < 1_000_000_000);
    Ok(i128::from(stamp.timestamp()) * 1_000_000_000 + i128::from(stamp.timestamp_subsec_nanos()))
}

pub(super) fn port(text: &str) -> Option<u16> {
    let number = text.parse::<u16>().ok()?;
    (number > 0 && number.to_string() == text).then_some(number)
}

fn object(value: &Value) -> Result<Option<&Map<String, Value>>> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(value.as_object().context("expected Docker object")?))
    }
}

fn array(value: &Value) -> Result<&[Value]> {
    if value.is_null() {
        Ok(&[])
    } else {
        Ok(value.as_array().context("expected Docker array")?)
    }
}

pub(super) fn membership(
    name: Option<&str>,
    label_project: &Value,
    service: &Value,
    project: &str,
    edge: Option<&str>,
) -> Option<String> {
    if let Some(name) = name.filter(|name| Some(*name) == edge) {
        return (label_project != project).then(|| format!("co-tenant/{name}"));
    }
    let service = service.as_str()?;
    (label_project == project
        && (CORE.contains(&service)
            || if edge.is_some() {
                service == "kafka"
            } else {
                OPTIONAL.contains(&service)
            }))
    .then(|| format!("saltation/{service}"))
}

pub(super) fn required_members(edge: Option<&str>) -> impl Iterator<Item = String> {
    let mut members = CORE.map(|service| format!("saltation/{service}")).to_vec();
    if let Some(edge) = edge {
        members.extend(["saltation/kafka".into(), format!("co-tenant/{edge}")]);
    }
    members.sort();
    members.into_iter()
}

pub(super) type Candidates = BTreeMap<String, Vec<(String, String)>>;

pub(super) fn inventory_row(
    row: &Value,
    candidates: &mut Candidates,
    project: &str,
    phase: &str,
    edge: Option<&str>,
) -> Result<Option<String>> {
    object(
        row.get("Labels")
            .context("missing Docker inventory labels")?,
    )?;
    let labels = &row["Labels"];
    let names: Vec<_> = row["Names"]
        .as_array()
        .context("invalid Docker inventory names")?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(|name| name.strip_prefix('/').unwrap_or(name))
                .context("invalid Docker inventory name")
        })
        .collect::<Result<_>>()?;
    if labels[PROJECT_LABEL] != project && !names.iter().any(|name| Some(*name) == edge) {
        return Ok((edge.is_some()
            && !matches!(row["State"].as_str(), Some("created" | "exited" | "dead")))
        .then(|| format!("{phase}: unknown active Docker container in Classic inventory."))
        .or_else(|| {
            names
                .iter()
                .any(|name| {
                    name.strip_prefix(project)
                        .is_some_and(|rest| rest.starts_with('-'))
                })
                .then(|| {
                    format!(
                        "{phase}: Docker container uses the project name without its Compose label."
                    )
                })
        }));
    }
    let [name] = names.as_slice() else {
        return Ok(Some(format!(
            "{phase}: ambiguous name on a Docker project or co-tenant container."
        )));
    };
    if !NAME.is_match(name) {
        return Ok(Some(format!(
            "{phase}: ambiguous name on a Docker project or co-tenant container."
        )));
    }
    let member = membership(
        Some(name),
        &labels[PROJECT_LABEL],
        &labels[SERVICE_LABEL],
        project,
        edge,
    );
    let (Some(member), Some(id)) = (member, matching(&row["Id"], &ID)) else {
        return Ok(Some(format!(
            "{phase}: unknown Docker project membership or container identity."
        )));
    };
    if member
        .strip_prefix("saltation/")
        .is_some_and(|service| OPTIONAL.contains(&service))
        && matches!(row["State"].as_str(), Some("created" | "exited" | "dead"))
    {
        return Ok(None);
    }
    candidates
        .entry(member)
        .or_default()
        .push((id.into(), (*name).into()));
    Ok(None)
}

#[derive(Clone, Copy)]
pub(super) struct CpuRatio {
    pub(super) numerator: i128,
    pub(super) denominator: i128,
}

impl CpuRatio {
    pub(super) fn new(numerator: i128, denominator: i128) -> Self {
        let divisor = gcd(numerator, denominator);
        Self {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        }
    }

    pub(super) fn add(self, other: Self) -> Option<Self> {
        let divisor = gcd(self.denominator, other.denominator);
        let left_scale = other.denominator / divisor;
        let right_scale = self.denominator / divisor;
        let numerator = self
            .numerator
            .checked_mul(left_scale)?
            .checked_add(other.numerator.checked_mul(right_scale)?)?;
        let reduction = gcd(numerator, divisor);
        let denominator = right_scale.checked_mul(other.denominator / reduction)?;
        Some(Self {
            numerator: numerator / reduction,
            denominator,
        })
    }

    pub(super) fn vcpu(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }

    pub(super) fn exceeds(self, budget: i128) -> bool {
        let whole = self.numerator / self.denominator;
        whole > budget || (whole == budget && self.numerator % self.denominator != 0)
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn cpu_limit(config: &Value) -> Result<Option<CpuRatio>> {
    let integer = |key: &str| {
        config.get(key).map_or(Ok(0), |value| {
            value.as_i64().context("expected Docker CPU integer")
        })
    };
    let (nano, quota, period) = (
        integer("NanoCpus")?,
        integer("CpuQuota")?,
        integer("CpuPeriod")?,
    );
    if nano > 0 {
        ensure!(quota <= 0);
        return Ok(Some(CpuRatio::new(nano.into(), 1_000_000_000)));
    }
    Ok((quota > 0 && period >= 0).then(|| {
        CpuRatio::new(
            quota.into(),
            if period == 0 { 100_000 } else { period.into() },
        )
    }))
}

fn network_settings(raw: &Value) -> Result<BTreeMap<&str, bool>> {
    let settings = &raw["NetworkSettings"];
    object(settings)?;
    let mut networks = BTreeMap::new();
    for values in object(&settings["Networks"])?
        .into_iter()
        .flat_map(Map::values)
    {
        ensure!(values.is_object());
        if let Some(id) = matching(&values["NetworkID"], &ID) {
            let aliases = array(&values["Aliases"])?;
            let dns_names = array(&values["DNSNames"])?;
            networks.insert(
                id,
                aliases.iter().chain(dns_names).any(|name| name == "oracle"),
            );
        }
    }
    Ok(networks)
}

fn loopback_ports(raw: &Value) -> Result<BTreeMap<&str, BTreeSet<u16>>> {
    let mut ports = BTreeMap::new();
    for (private, mappings) in object(&raw["NetworkSettings"]["Ports"])?
        .into_iter()
        .flatten()
    {
        if !PRIVATE_PORT.is_match(private) {
            continue;
        }
        let mut published = BTreeSet::new();
        for mapping in array(mappings)? {
            ensure!(mapping.is_object());
            if mapping["HostIp"] == "127.0.0.1"
                && let Some(public) = mapping["HostPort"].as_str().and_then(port)
            {
                published.insert(public);
            }
        }
        ports.insert(private.as_str(), published);
    }
    Ok(ports)
}

fn bank_configuration(config: &Value, host: &Value, record: &mut Value) -> Result<()> {
    let mut settings = BTreeMap::new();
    for entry in array(&config["Env"])? {
        let entry = entry.as_str().context("invalid Docker environment entry")?;
        if let Some((
            key @ ("SALTATION_GENERATOR_ADDR"
            | "SALTATION_METRICS_ADDR"
            | "SALTATION_DB_CONNECT"
            | "SALTATION_DB_USER"),
            value,
        )) = entry.split_once('=')
        {
            ensure!(settings.insert(key, value).is_none());
        }
    }
    let listener = |key, default| {
        settings
            .get(key)
            .copied()
            .unwrap_or(default)
            .strip_prefix("0.0.0.0:")
            .and_then(port)
    };
    record["listeners"] = json!({
        "bank": listener("SALTATION_GENERATOR_ADDR", "0.0.0.0:8081"),
        "metrics": listener("SALTATION_METRICS_ADDR", "0.0.0.0:9100"),
    });
    let host_override =
        !array(&host["ExtraHosts"])?.is_empty() || !array(&host["Links"])?.is_empty();
    let oracle_service = settings
        .get("SALTATION_DB_CONNECT")
        .and_then(|dsn| ORACLE_INTERNAL.captures(dsn))
        .filter(|_| !host_override)
        .map(|capture| capture[1].to_ascii_uppercase());
    let oracle_user = settings
        .get("SALTATION_DB_USER")
        .filter(|value| ORACLE_USER.is_match(value))
        .map(|value| value.to_ascii_uppercase());
    record["oracle_service"] = json!(oracle_service);
    record["oracle_user"] = json!(oracle_user);
    Ok(())
}

pub(super) fn inspect_record(
    raw: &Value,
    id: &str,
    name: &str,
    member: &str,
    project: &str,
    edge: Option<&str>,
) -> Result<Value> {
    ensure!(raw["Id"] == id && raw["Name"] == format!("/{name}"));
    let (state, config, host) = (&raw["State"], &raw["Config"], &raw["HostConfig"]);
    let labels = config
        .get("Labels")
        .context("missing Docker inspect labels")?;
    object(labels)?;
    ensure!(
        membership(
            Some(name),
            &labels[PROJECT_LABEL],
            &labels[SERVICE_LABEL],
            project,
            edge,
        )
        .as_deref()
            == Some(member)
    );
    let running = state["Running"]
        .as_bool()
        .context("missing Docker running state")?;
    let oom_killed = state["OOMKilled"]
        .as_bool()
        .context("missing Docker OOM state")?;
    let health = &state["Health"];
    let healthcheck = &config["Healthcheck"];
    object(healthcheck)?;
    let test = array(&healthcheck["Test"])?;
    let health_status = if health.is_null() {
        ensure!(test.first().is_none_or(|command| command == "NONE"));
        "none"
    } else {
        health["Status"]
            .as_str()
            .filter(|status| HEALTH.contains(status))
            .context("invalid Docker health")?
    };
    let started = &state["StartedAt"];
    timestamp(started)?;
    let restarts = raw["RestartCount"]
        .as_u64()
        .context("invalid Docker restart count")?;
    let cpu = cpu_limit(host)?;
    let memory = host["Memory"]
        .as_i64()
        .context("invalid Docker memory limit")?;
    let image = matching(&raw["Image"], &IMAGE).context("invalid Docker image ID")?;
    let config_hash = matching(&labels[CONFIG_HASH_LABEL], &ID);
    ensure!(!member.starts_with("saltation/") || config_hash.is_some());
    let networks = network_settings(raw)?;
    let oracle_aliases: Vec<_> = networks
        .iter()
        .filter_map(|(&id, &alias)| alias.then_some(id))
        .collect();
    let mut record = json!({
        "id": id, "name": name, "membership": member, "image_id": image,
        "compose_config_hash": config_hash,
        "running": running && state.get("Status").context("missing Docker status")? == "running",
        "oom_killed": oom_killed, "health": health_status, "started_at": started, "restart_count": restarts,
        "cpu_limit_vcpu": cpu.map(CpuRatio::vcpu),
        "cpu_limit_ratio": cpu.map(|ratio| [ratio.numerator as i64, ratio.denominator as i64]),
        "memory_limit_bytes": memory,
        "oracle_alias_network_ids": oracle_aliases,
    });
    if edge.is_some() {
        let pid = state["Pid"].as_u64().filter(|pid| *pid > 0);
        record["effective_cgroup"] = json!(pid.and_then(|pid| super::cgroup::read(pid, Some(id))));
        if member.starts_with("saltation/") {
            record["ports_private"] = json!(
                host["NetworkMode"].as_str().is_some_and(|mode| {
                    mode != "host" && mode != "none" && !mode.starts_with("container:")
                }) && host["PublishAllPorts"] == false
                    && object(&host["PortBindings"])?.is_none_or(Map::is_empty)
                    && object(&raw["NetworkSettings"]["Ports"])?
                        .into_iter()
                        .flatten()
                        .all(|(_, rows)| rows.is_null())
            );
            let mut ips = BTreeMap::new();
            for endpoint in object(&raw["NetworkSettings"]["Networks"])?
                .into_iter()
                .flat_map(Map::values)
            {
                let network =
                    matching(&endpoint["NetworkID"], &ID).context("missing network ID")?;
                let ip = endpoint["IPAddress"]
                    .as_str()
                    .context("missing IPv4 endpoint")?;
                ensure!(ips.insert(network, ip).is_none());
            }
            record["network_ipv4"] = json!(ips);
        }
    }
    if matches!(member, BANK | ORACLE) {
        record["network_ids"] = json!(networks.keys().collect::<Vec<_>>());
        record["loopback_tcp_ports"] = json!(loopback_ports(raw)?);
    }
    if member == BANK {
        bank_configuration(config, host, &mut record)?;
        let revision = &labels[REVISION_LABEL];
        record["container_image_revision"] = json!(matching(revision, &REVISION));
        record["container_revision_label_valid"] =
            json!(revision.is_null() || !record["container_image_revision"].is_null());
    }
    Ok(record)
}

pub(super) async fn bank_image_revision(client: &Client, id: &str) -> Option<String> {
    let image = engine::get(client, &format!("/images/{id}/json"))
        .await
        .ok()?;
    (image["Id"] == id)
        .then(|| matching(&image["Config"]["Labels"][REVISION_LABEL], &REVISION).map(str::to_owned))
        .flatten()
}

pub(super) async fn oracle_route(
    client: &Client,
    project: &str,
    containers: &Containers,
    classic: bool,
    endpoints: &mut Value,
) -> Option<String> {
    let bank = containers.get(BANK)?;
    let oracle = containers.get(ORACLE)?;
    bank["oracle_service"].as_str()?;
    let bank_networks = bank["network_ids"].as_array()?;
    let route = {
        let mut routes = containers.iter().flat_map(|(member, record)| {
            record["oracle_alias_network_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|id| bank_networks.contains(id))
                .map(move |id| (member, id))
        });
        let (member, id) = routes.next()?;
        if routes.next().is_some()
            || member != ORACLE
            || !oracle["network_ids"].as_array()?.contains(id)
        {
            return None;
        }
        id.as_str()?
    };
    let known_ids: BTreeSet<_> = containers
        .iter()
        .filter(|(member, _)| member.starts_with("saltation/"))
        .filter_map(|(_, record)| record["id"].as_str())
        .collect();
    let mut private = json!({});
    let mut classic_networks = BTreeSet::new();
    for attached in bank_networks {
        let attached = attached.as_str()?;
        let network = engine::get(client, &format!("/networks/{attached}"))
            .await
            .ok()?;
        let members = network["Containers"].as_object()?;
        let labels = &network["Labels"];
        if network["Id"] != attached
            || labels[PROJECT_LABEL] != project
            || !members.keys().all(|id| known_ids.contains(id.as_str()))
            || !members.contains_key(bank["id"].as_str()?)
            || (attached == route
                && (labels[NETWORK_LABEL] != "data"
                    || !members.contains_key(oracle["id"].as_str()?)))
        {
            return None;
        }
        if classic {
            let label = labels[NETWORK_LABEL].as_str()?;
            if network["Driver"] != "bridge"
                || network["Scope"] != "local"
                || !classic_networks.insert(label.to_owned())
            {
                return None;
            }
            let address = |record: &Value| {
                let expected = record["network_ipv4"][attached].as_str()?;
                let (actual, _) = members.get(record["id"].as_str()?)?["IPv4Address"]
                    .as_str()?
                    .split_once('/')?;
                let ip = actual.parse::<std::net::Ipv4Addr>().ok()?;
                (expected == actual && ip.is_private()).then_some(ip.to_string())
            };
            match label {
                "data" if attached == route => private["oracle_data_ip"] = json!(address(oracle)?),
                "internal" | "obs" => {
                    private[format!("bank_{label}_ip")] = json!(address(bank)?);
                    private[format!("bank_{label}_network_id")] = json!(attached);
                }
                "classic_data" => {
                    let kafka = containers.get("saltation/kafka")?;
                    address(bank)?;
                    address(kafka)?;
                    if kafka["network_ipv4"].as_object()?.len() != 1 || members.len() != 2 {
                        return None;
                    }
                }
                "edge" => {}
                _ => return None,
            }
        }
    }
    if classic {
        if classic_networks.len() != 5 {
            return None;
        }
        *endpoints = private;
    }
    Some(route.to_owned())
}
