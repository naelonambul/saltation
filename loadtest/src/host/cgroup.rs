use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path},
};

pub(super) const DRIVER_MEMORY: u64 = 1024 * 1024 * 1024;
pub(super) const CPU_BUDGET_HUNDREDTHS: i128 = 390;
pub(super) const MEMORY_BUDGET: i128 = 22_000_000_000;

pub(super) fn read(pid: u64, container: Option<&str>) -> Option<Value> {
    let membership = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))?;
    let path = Path::new(path);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let leaf = path.file_name()?.to_str()?;
    if let Some(id) = container {
        if leaf != id
            && leaf
                .strip_prefix("docker-")
                .and_then(|v| v.strip_suffix(".scope"))
                != Some(id)
        {
            return None;
        }
    } else if !leaf.starts_with("saltation-classic-transfer-") || !leaf.ends_with(".scope") {
        return None;
    }
    let root = Path::new("/sys/fs/cgroup");
    let directory = root.join(path);
    let (quota, period) = cpu_max(&directory)??;
    let memory = memory_max(&directory)??;
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let cpus = status
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
    if cpus.trim().is_empty()
        || (container.is_none()
            && (u128::from(quota) * 5 != u128::from(period) * 4
                || memory != DRIVER_MEMORY
                || fs::read_to_string(directory.join("cgroup.procs"))
                    .ok()?
                    .trim()
                    != pid.to_string()))
    {
        return None;
    }
    for parent in directory
        .ancestors()
        .skip(1)
        .take_while(|parent| *parent != root)
    {
        if cpu_max(parent)?.is_some_and(|(parent_quota, parent_period)| {
            u128::from(parent_quota) * u128::from(period)
                < u128::from(quota) * u128::from(parent_period)
        }) || memory_max(parent)?.is_some_and(|limit| limit < memory)
        {
            return None;
        }
    }
    Some(
        json!({"pid": pid, "path": path, "cpu_limit_ratio": [quota, period], "memory_limit_bytes": memory, "cpus": cpus.trim()}),
    )
}

fn cpu_max(directory: &Path) -> Option<Option<(u64, u64)>> {
    let raw = fs::read_to_string(directory.join("cpu.max")).ok()?;
    let mut values = raw.split_whitespace();
    let limit = values.next()?;
    let period = positive(values.next()?)?;
    if values.next().is_some() {
        return None;
    }
    if limit == "max" {
        return Some(None);
    }
    Some(Some((positive(limit)?, period)))
}

fn memory_max(directory: &Path) -> Option<Option<u64>> {
    let raw = fs::read_to_string(directory.join("memory.max")).ok()?;
    if raw.trim() == "max" {
        return Some(None);
    }
    Some(Some(positive(raw.trim())?))
}

fn positive(value: &str) -> Option<u64> {
    value.parse().ok().filter(|number| *number > 0)
}
